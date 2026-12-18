import { open } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import { AlertTriangle, ArrowLeft, ArrowRight, Check, CheckCircle2, Copy, Download, FolderOpen, LoaderCircle, Send, ShieldAlert } from "lucide-react";
import { cloneElement, useEffect, useRef, useState, type FormEvent, type InputHTMLAttributes, type PointerEvent, type ReactElement, type ReactNode, type SelectHTMLAttributes } from "react";
import welcomeLogo from "../../../resources/datanexa.png";
import brandLogo from "../../../resources/icon.png";
import agentArt from "../../../resources/onboarding/ill2-agent.png";
import chooseArt from "../../../resources/onboarding/ill2-choose.png";
import connectArt from "../../../resources/onboarding/ill2-connect.png";
import jdbcArt from "../../../resources/onboarding/ill2-jdbc.png";
import { DATABASE_LOGOS } from "../../app/assets";
import { buildAgentPrompt, compactConnectionError, defaultPort, enabledAccessTokens, newConnectionDraft } from "../../app/utils";
import { LanguageSwitcher } from "../../components/chrome";
import { Field } from "../../components/ui";
import { formatMessage, type I18nMessages, type Locale } from "../../i18n";
import { api, isTauri } from "../../lib/tauri";
import type { AppSnapshot, ConnectionConfig, DatabaseType, ImportJdbcDriverInput, InstallJdbcDriverInput, JdbcDriverBundle, JdbcInstallProgress, JdbcRuntimeInstallProgress, JdbcStatus } from "../../types";
import { PromptTokenDialog, TokenDialog } from "../access/AccessControlView";
import { MAVEN_REPOSITORIES, suggestJdbcUrl } from "../connections/jdbc-templates";
import { JdbcInstallProgressView, JdbcRuntimeProgressView } from "../settings/JdbcProgress";
import "./onboarding.css";

type Step = "welcome" | "database" | "jdbc" | "connect" | "agent";
type Action = "select" | "file" | "connect" | "connected" | "jdbc" | "copy" | "finish";
type PromptToken = { id: string } | { name: string };
type ConnectionFieldName = "jdbcDriver" | "jdbcUrl" | "host" | "port" | "database";
type InvalidField = { name: string; message: string };

const connectionErrorId = "onboarding-connection-field-error";

function ConnectionFieldError({ message }: { message: string }) {
  return (
    <p className="onboarding-gel onboarding-field-error" id={connectionErrorId} role="alert">
      <AlertTriangle size={14} aria-hidden="true" />{message}
    </p>
  );
}

function ConnectionField({ name, label, span, invalid, children }: {
  name: ConnectionFieldName;
  label: string;
  span?: boolean;
  invalid: InvalidField | null;
  children: ReactElement<InputHTMLAttributes<HTMLInputElement> | SelectHTMLAttributes<HTMLSelectElement>>;
}) {
  const message = invalid?.name === name ? invalid.message : undefined;
  return (
    <div className={clsx("onboarding-connection-field", span && "span-all")}>
      <Field label={label}>
        {cloneElement(children, { name, "aria-invalid": message ? true : undefined, "aria-describedby": message ? connectionErrorId : undefined })}
      </Field>
      {message && <ConnectionFieldError message={message} />}
    </div>
  );
}

const DATABASES: ReadonlyArray<{ type: DatabaseType; label: string }> = [
  { type: "sqlite", label: "SQLite" },
  { type: "mysql", label: "MySQL" },
  { type: "postgres", label: "PostgreSQL" },
  { type: "jdbc", label: "JDBC" }
];

interface WizardProps {
  t: I18nMessages;
  locale: Locale;
  languageBusy: boolean;
  onLocaleChange: (locale: Locale) => void;
  snapshot: AppSnapshot | null;
  jdbcStatus: JdbcStatus | null;
  jdbcBusy: boolean;
  driverProgress: JdbcInstallProgress | null;
  runtimeProgress: JdbcRuntimeInstallProgress | null;
  leaving: boolean;
  onSnapshot: (snapshot: AppSnapshot) => void;
  onRefreshJdbc: () => Promise<void>;
  onInstallRuntime: () => Promise<boolean>;
  onSelectJavaHome: (path: string) => Promise<void>;
  onInstallDriver: (input: InstallJdbcDriverInput) => Promise<boolean>;
  onImportDriver: (input: ImportJdbcDriverInput) => Promise<boolean>;
  onFinish: (completed: boolean) => Promise<void>;
  onExited: () => void;
}

const gelPointer = {
  onPointerMove(event: PointerEvent<HTMLElement>) {
    if (event.pointerType !== "mouse") return;
    const { currentTarget: surface, clientX, clientY } = event;
    const bounds = surface.getBoundingClientRect();
    surface.style.setProperty("--glow-position", `${clientX - bounds.left}px ${clientY - bounds.top}px`);
    surface.dataset.glow = "";
  },
  onPointerLeave(event: PointerEvent<HTMLElement>) {
    delete event.currentTarget.dataset.glow;
  }
};

function motionDelay(duration: number) {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches ? 0 : duration;
}

function WizardHeading({ title, description }: { title: string; description: string }) {
  return <><h1 id="onboarding-title" tabIndex={-1}>{title}</h1><p className="onboarding-description">{description}</p></>;
}

function PrepCard({ number, title, description, ready, locked, progress, children }: {
  number: number;
  title: string;
  description: string;
  ready: boolean;
  locked?: boolean;
  progress?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <section className={clsx("onboarding-gel", "onboarding-prep-card", { ready, locked })} {...gelPointer}>
      <div className="onboarding-prep-heading">
        <span className="onboarding-prep-number">{ready ? <Check size={15} /> : number}</span>
        <div><h2>{title}</h2><p>{description}</p></div>
      </div>
      {progress}
      {children}
    </section>
  );
}

export function OnboardingWizard({ t, locale, languageBusy, onLocaleChange, snapshot, jdbcStatus, jdbcBusy, driverProgress, runtimeProgress, leaving, onSnapshot, onRefreshJdbc,
  onInstallRuntime, onSelectJavaHome, onInstallDriver, onImportDriver, onFinish, onExited }: WizardProps) {
  const text = t.onboarding;
  const [step, setStep] = useState<Step>("welcome");
  const [draft, setDraft] = useState<ConnectionConfig | null>(null);
  const [password, setPassword] = useState("");
  const [savedConnectionId, setSavedConnectionId] = useState<string | null>(null);
  const [action, setAction] = useState<Action | null>(null);
  const [error, setError] = useState("");
  const [invalidField, setInvalidField] = useState<InvalidField | null>(null);
  const [copied, setCopied] = useState(false);
  const [tokenDialog, setTokenDialog] = useState<"create" | "choose" | null>(null);
  const [tokenName, setTokenName] = useState("");
  const promptButtonRef = useRef<HTMLButtonElement | null>(null);
  const [coordinate, setCoordinate] = useState("");
  const [repository, setRepository] = useState(MAVEN_REPOSITORIES[0].url);
  const [customRepository, setCustomRepository] = useState("");
  const scrollRef = useRef<HTMLDivElement>(null);
  const transitionTimer = useRef<number | undefined>(undefined);

  const jdbc = draft?.type === "jdbc";
  const order: Step[] = jdbc ? ["welcome", "database", "jdbc", "connect", "agent"] : ["welcome", "database", "connect", "agent"];
  const stepNumber = order.indexOf(step) + 1;
  const stepLabel = formatMessage(text.step, { current: stepNumber, total: order.length, name: text[`${step}Step`] });
  const saved = draft !== null && savedConnectionId === draft.id;
  const selectingDatabase = action === "select" ? draft?.type : null;
  const sqliteFileError = invalidField?.name === "sqliteFile" ? invalidField.message : undefined;
  const canConnect = snapshot?.audit_migration.status === "ready" && !snapshot.emergency_disconnect;
  const runtimeReady = jdbcStatus?.runtime.available === true;
  const drivers = jdbcStatus?.drivers ?? [];
  const bundle = drivers.find((driver) => driver.bundle_id === draft?.jdbc_bundle_id);
  const busy = action !== null || leaving;

  useEffect(() => {
    const scroll = scrollRef.current;
    scroll?.querySelector<HTMLElement>("h1")?.focus({ preventScroll: true });
    if (scroll) scroll.scrollTop = 0;
  }, [step, copied]);

  useEffect(() => () => window.clearTimeout(transitionTimer.current), []);

  function go(next: Step) {
    setError("");
    setInvalidField(null);
    setStep(next);
  }

  function afterMotion(duration: number, update: () => void) {
    const delay = motionDelay(duration);
    if (delay === 0) update();
    else transitionTimer.current = window.setTimeout(update, delay);
  }

  async function run(kind: Action, operation: () => Promise<void>) {
    setAction(kind);
    setError("");
    try {
      await operation();
    } catch (cause) {
      setError(compactConnectionError(cause));
    } finally {
      setAction(null);
    }
  }

  function chooseDatabase(type: DatabaseType, label: string) {
    setError("");
    if (draft?.type !== type) {
      const connection = newConnectionDraft(label);
      const port = defaultPort(type);
      setDraft({ ...connection, type, port, host: port ? connection.host : null, ssl_mode: port ? connection.ssl_mode : null });
      setPassword("");
      setSavedConnectionId(null);
    }
    setAction("select");
    afterMotion(260, () => {
      setAction(null);
      go(type === "jdbc" ? "jdbc" : "connect");
    });
  }

  function patchDraft(patch: Partial<ConnectionConfig>) {
    setDraft((current) => current && { ...current, ...patch });
    setError("");
  }

  function chooseBundle(driver: JdbcDriverBundle) {
    if (!draft || saved) return;
    patchDraft({
      jdbc_bundle_id: driver.bundle_id,
      jdbc_url: suggestJdbcUrl(draft.jdbc_url, driver),
      jdbc_driver_class: driver.driver_classes.includes(draft.jdbc_driver_class ?? "") ? draft.jdbc_driver_class : null
    });
  }

  function pickSqliteFile() {
    void run("file", async () => {
      try {
        const selected = await api.pickSqliteFile(t.fileDialog.pickSqliteFile);
        if (selected) {
          patchDraft({ database: selected });
          setInvalidField(null);
        }
      } catch {
        setError(t.fileDialog.sqliteFilePickerFailed);
      }
    });
  }

  function validateConnectionForm(form: HTMLFormElement) {
    for (const field of form.querySelectorAll<HTMLInputElement | HTMLSelectElement>("input[required], select[required]")) {
      if (!field.willValidate) continue;
      const value = field.value.trim();
      const message = field.name === "port" && (field.validity.badInput || (value && !field.validity.valid)) ? text.portInvalid
        : !value ? text.fieldRequired
          : field.name === "jdbcUrl" && !value.startsWith("jdbc:") ? text.jdbcUrlInvalid : "";
      if (message) {
        field.focus();
        setInvalidField({ name: field.name, message });
        return false;
      }
    }
    if (draft?.type === "sqlite" && !draft.database.trim()) {
      setInvalidField({ name: "sqliteFile", message: t.fileDialog.pickSqliteFile });
      form.querySelector<HTMLButtonElement>(".onboarding-file")?.focus();
      return false;
    }
    setInvalidField(null);
    return true;
  }

  async function connect(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!draft || busy || !canConnect) return;
    if (saved) { go("agent"); return; }
    setError("");
    if (!validateConnectionForm(event.currentTarget)) return;
    setAction("connect");
    try {
      const input = { connection: draft, password: password || null };
      await api.testConnectionInput(input);
      onSnapshot(await api.upsertConnection(input));
      setSavedConnectionId(draft.id);
      setPassword("");
      setAction("connected");
      afterMotion(750, () => { setAction(null); go("agent"); });
    } catch (cause) {
      const detail = compactConnectionError(cause);
      setError(detail ? `${text.connectionError}\n${detail}` : text.connectionError);
      setAction(null);
    }
  }

  function selectExternalJava() {
    void run("jdbc", async () => {
      const path = await open({ title: t.settings.selectJavaRuntime, directory: true, multiple: false });
      if (typeof path === "string") await onSelectJavaHome(path);
    });
  }

  function importLocalDriver() {
    void run("jdbc", async () => {
      const paths = await open({ title: t.settings.selectJdbcJars, multiple: true, filters: [{ name: "JAR", extensions: ["jar"] }] });
      if (!Array.isArray(paths) || paths.length === 0) return;
      const name = paths[0].split(/[\\/]/).pop()?.replace(/\.jar$/i, "").slice(0, 80) || "JDBC";
      await onImportDriver({ display_name: name, paths });
    });
  }

  function installRuntime() {
    void run("jdbc", async () => { await onInstallRuntime(); });
  }

  function installDriver(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (jdbcActionsBusy || !runtimeReady || !coordinatesValid) return;
    const mavenCoordinate = coordinate.trim();
    const [, name] = mavenCoordinate.split(":");
    void run("jdbc", async () => {
      await onInstallDriver({ display_name: name.trim().slice(0, 80), maven_coordinate: mavenCoordinate,
        repository_url: repository === "custom" ? customRepository.trim() : repository });
    });
  }

  function continueJdbc() {
    if (!jdbcReady || jdbcActionsBusy) return;
    chooseBundle(bundle ?? drivers[0]);
    go("connect");
  }

  function validatePromptToken(current: AppSnapshot, token?: PromptToken) {
    if (current.config.server.require_token !== Boolean(token)) throw new Error(text.tokenUnavailable);
    if (!token) return;
    const eligible = enabledAccessTokens(current.access_tokens);
    if ("id" in token ? !eligible.some(({ id }) => id === token.id) : eligible.length !== 0) {
      throw new Error(text.tokenUnavailable);
    }
  }

  async function writePrompt(current: AppSnapshot, token?: PromptToken) {
    validatePromptToken(current, token);
    if (!current.server_status.running) {
      current = await api.startServer();
      onSnapshot(current);
      validatePromptToken(current, token);
    }
    const creatingToken = token && "name" in token;
    let secret: string | undefined;
    if (token && "name" in token) {
      secret = (await api.createAccessToken(token.name)).secret;
    } else if (token) {
      secret = (await api.getAccessTokenSecret(token.id)).secret;
    }
    try {
      await navigator.clipboard.writeText(buildAgentPrompt(t, current.server_status.endpoint, Boolean(token), secret));
    } catch (error) {
      // The token already exists; return to Copy so the next attempt reuses it.
      if (creatingToken) setTokenDialog(null);
      throw error;
    }
    setTokenDialog(null);
    setCopied(true);
  }

  function copyPrompt(button: HTMLButtonElement) {
    promptButtonRef.current = button;
    void run("copy", async () => {
      const current = await api.snapshot();
      onSnapshot(current);
      if (!current.config.server.require_token) {
        await writePrompt(current);
        return;
      }
      const eligible = enabledAccessTokens(current.access_tokens);
      if (eligible.length === 1) {
        await writePrompt(current, { id: eligible[0].id });
      } else {
        setTokenName("");
        setTokenDialog(eligible.length === 0 ? "create" : "choose");
      }
    });
  }

  function submitPromptToken(token: PromptToken) {
    if (busy) return;
    void run("copy", async () => {
      const current = await api.snapshot();
      onSnapshot(current);
      await writePrompt(current, token);
    });
  }

  function closeTokenDialog() {
    setTokenDialog(null);
    setError("");
  }

  function restorePromptFocus(event: Event) {
    event.preventDefault();
    promptButtonRef.current?.focus({ preventScroll: true });
  }

  function back() {
    if (step === "agent") setCopied(false);
    go(step === "agent" && !draft ? "database" : order[stepNumber - 2]);
  }

  function connectLater() {
    setDraft(null);
    setPassword("");
    go("agent");
  }

  const coordinatesValid = coordinate.trim().split(":").length === 3 && coordinate.split(":").every((part) => part.trim())
    && (repository !== "custom" || customRepository.trim());
  const externalJavaInvalid = jdbcStatus?.runtime.available === false && Boolean(snapshot?.config.settings.jdbc_java_home);
  const jdbcActionsBusy = busy || jdbcBusy;
  const jdbcReady = runtimeReady && drivers.length > 0;
  const showGuide = step === "agent" && !copied && !busy && Boolean(snapshot) && !tokenDialog;
  const databaseLabel = DATABASES.find(({ type }) => type === draft?.type)?.label ?? "";

  return (
    <main className={clsx("onboarding", leaving && "onboarding-leaving")} aria-labelledby="onboarding-title"
      ref={(element) => { if (element) element.inert = leaving; }}
      onAnimationEnd={(event) => { if (leaving && event.target === event.currentTarget) onExited(); }}>
      <div className="onboarding-aurora" aria-hidden="true" />
      <header className="onboarding-header">
        {step !== "welcome" && <span className="onboarding-brand"><img src={brandLogo} alt="" />DataNexa</span>}
        <div className="onboarding-header-actions">
          {step === "welcome" && <LanguageSwitcher t={t} locale={locale} disabled={busy || languageBusy || !snapshot} onChange={onLocaleChange} />}
          <button type="button" className="button ghost onboarding-skip" disabled={busy} onClick={() => void run("finish", () => onFinish(false))}>{text.skip}</button>
        </div>
      </header>
      <div className="onboarding-scroll" ref={scrollRef}>
        <div key={`${step}-${copied}`} className="onboarding-screen">
          {step === "welcome" && <>
            <div className="onboarding-hero"><div className="onboarding-welcome-mark"><img src={welcomeLogo} alt="" /></div></div>
            <WizardHeading title={text.welcomeTitle} description={text.welcomeText} />
          </>}
          {step === "database" && <>
            <div className="onboarding-hero"><img src={chooseArt} alt="" /></div>
            <WizardHeading title={text.databaseTitle} description={text.databaseText} />
            <div className="onboarding-databases">
              {DATABASES.map(({ type, label }) => (
                <button key={type} type="button" className={clsx("onboarding-gel", "onboarding-db", type === selectingDatabase && "selected")}
                  disabled={busy} onClick={() => chooseDatabase(type, label)} {...gelPointer}>
                  <img src={DATABASE_LOGOS[type]} alt="" /><strong>{label}</strong>
                </button>
              ))}
            </div>
          </>}
          {step === "jdbc" && (
            <div className="onboarding-split">
              <img className="onboarding-form-art" src={jdbcArt} alt="" />
              <div>
                <WizardHeading title={text.jdbcTitle} description={text.jdbcText} />
                <div className="onboarding-preparation">
                  <PrepCard number={1} title={t.settings.jdbcRuntime} ready={runtimeReady}
                    description={!jdbcStatus ? t.settings.runtimeChecking : runtimeReady ? jdbcStatus.runtime.java_version ?? t.settings.runtimeAvailable : externalJavaInvalid ? text.runtimeExternalInvalid : text.runtimeText}
                    progress={runtimeProgress && <JdbcRuntimeProgressView t={t} progress={runtimeProgress} />}>
                    {!runtimeReady && !runtimeProgress && (
                      <div className="onboarding-prep-actions">
                        {isTauri && <button className="button ghost" type="button" onClick={selectExternalJava} disabled={jdbcActionsBusy || !snapshot}>
                          <FolderOpen size={15} />{t.settings.selectJavaRuntime}
                        </button>}
                        {!jdbcStatus ? <button className="button soft" type="button" onClick={() => void run("jdbc", onRefreshJdbc)} disabled={jdbcActionsBusy}>
                          {t.common.refresh}
                        </button> : !externalJavaInvalid && <button className="button primary" type="button" onClick={installRuntime} disabled={jdbcActionsBusy}>
                          <Download size={15} />{text.runtimeDownload}
                        </button>}
                      </div>
                    )}
                  </PrepCard>
                  <PrepCard number={2} title={t.settings.jdbcDrivers} ready={drivers.length > 0} locked={!runtimeReady}
                    description={drivers[0]?.display_name ?? text.driverText}
                    progress={driverProgress && <JdbcInstallProgressView t={t} progress={driverProgress} />}>
                    {runtimeReady && drivers.length === 0 && !driverProgress && (
                      <form className="onboarding-driver-form" onSubmit={installDriver}>
                        <fieldset className="onboarding-driver-fields" disabled={jdbcActionsBusy}>
                          <Field label={t.settings.mavenCoordinate}><input value={coordinate} onChange={(event) => setCoordinate(event.target.value)} placeholder="groupId:artifactId:version" autoComplete="off" /></Field>
                          <Field label={t.settings.mavenRepository}>
                            <select value={repository} onChange={(event) => setRepository(event.target.value)}>
                              {MAVEN_REPOSITORIES.map(({ label, url }) => <option key={url} value={url}>{label}</option>)}
                              <option value="custom">{t.settings.customRepository}</option>
                            </select>
                          </Field>
                          {repository === "custom" && <Field label={t.settings.customRepository}><input value={customRepository} onChange={(event) => setCustomRepository(event.target.value)} placeholder="https://repo.example.com/maven-public/" /></Field>}
                          <p className="onboarding-driver-note"><ShieldAlert size={16} />{t.settings.jdbcDriverSecurityNotice}</p>
                          <div className="onboarding-prep-actions">
                            {isTauri && <button className="button ghost" type="button" onClick={importLocalDriver}>
                              <FolderOpen size={15} />{t.settings.importJdbcDriver}
                            </button>}
                            <button className="button primary" type="submit" disabled={!coordinatesValid}>
                              <Download size={15} />{t.settings.installDriver}
                            </button>
                          </div>
                        </fieldset>
                      </form>
                    )}
                  </PrepCard>
                </div>
              </div>
            </div>
          )}
          {step === "connect" && draft && (
            <div className="onboarding-split">
              <img className="onboarding-form-art" src={connectArt} alt="" />
              <div>
                <WizardHeading title={formatMessage(text.connectTitle, { database: databaseLabel })} description={text.connectText} />
                <form id="onboarding-connection" className="onboarding-gel onboarding-form" noValidate onSubmit={connect}
                  onFocus={(event) => {
                    const field = event.target;
                    if (invalidField && (field instanceof HTMLInputElement || field instanceof HTMLSelectElement) && field.name !== invalidField.name) {
                      setInvalidField(null);
                    }
                  }}
                  onChange={(event) => {
                    const field = event.target as HTMLInputElement | HTMLSelectElement;
                    if (invalidField?.name === field.name) setInvalidField(null);
                  }} {...gelPointer}>
                  <fieldset className="onboarding-fields" disabled={busy || saved}>
                    {draft.type === "sqlite" ? (
                      <div className="onboarding-connection-field span-all">
                        <button type="button" className={clsx("button ghost onboarding-file", draft.database && "picked")} onClick={pickSqliteFile}
                          aria-invalid={sqliteFileError ? true : undefined} aria-describedby={sqliteFileError ? connectionErrorId : undefined}>
                          {draft.database ? <CheckCircle2 size={28} /> : <FolderOpen size={28} />}
                          <strong>{draft.database || t.fileDialog.pickSqliteFile}</strong><small>{draft.database ? text.readOnly : text.fileTypes}</small>
                        </button>
                        {sqliteFileError && <ConnectionFieldError message={sqliteFileError} />}
                      </div>
                    ) : <>
                      {jdbc ? <>
                        <ConnectionField name="jdbcDriver" invalid={invalidField} label={t.connectionDialog.jdbcDriver} span>
                          <select value={draft.jdbc_bundle_id ?? ""} required onChange={(event) => {
                            const driver = drivers.find((item) => item.bundle_id === event.target.value);
                            if (driver) chooseBundle(driver);
                          }}>
                            <option value="" disabled>{t.connectionDialog.jdbcDriverPlaceholder}</option>
                            {drivers.map((driver) => <option key={driver.bundle_id} value={driver.bundle_id}>{driver.display_name}</option>)}
                          </select>
                        </ConnectionField>
                        {bundle && bundle.driver_classes.length > 1 && <Field label={t.connectionDialog.jdbcDriverClass} span>
                          <select value={draft.jdbc_driver_class ?? ""} onChange={(event) => patchDraft({ jdbc_driver_class: event.target.value || null })}>
                            <option value="">{t.connectionDialog.driverClassAutoOption}</option>
                            {bundle.driver_classes.map((name) => <option key={name}>{name}</option>)}
                          </select>
                        </Field>}
                        <ConnectionField name="jdbcUrl" invalid={invalidField} label={t.connectionDialog.jdbcUrl} span><input required placeholder="jdbc:vendor:…" autoComplete="off" value={draft.jdbc_url ?? ""} onChange={(event) => patchDraft({ jdbc_url: event.target.value })} /></ConnectionField>
                      </> : <>
                        <ConnectionField name="host" invalid={invalidField} label={t.connectionDialog.host}><input required value={draft.host ?? ""} onChange={(event) => patchDraft({ host: event.target.value })} /></ConnectionField>
                        <ConnectionField name="port" invalid={invalidField} label={t.connectionDialog.port}><input className="onboarding-port" type="number" min={1} max={65535} required value={draft.port ?? ""} onChange={(event) => patchDraft({ port: event.target.value ? Number(event.target.value) : null })} /></ConnectionField>
                        <ConnectionField name="database" invalid={invalidField} label={t.connectionDialog.database} span><input required value={draft.database} onChange={(event) => patchDraft({ database: event.target.value })} /></ConnectionField>
                      </>}
                      <Field label={t.connectionDialog.username}>
                        <input value={draft.username ?? ""} onChange={(event) => patchDraft({ username: event.target.value })} />
                      </Field>
                      <Field label={t.connectionDialog.password}>
                        <input type="password" autoComplete="off" value={password} onChange={(event) => { setPassword(event.target.value); setError(""); }} />
                      </Field>
                    </>}
                  </fieldset>
                </form>
                {!canConnect && <p className="onboarding-hint">{text.connectionUnavailable}</p>}
              </div>
            </div>
          )}
          {step === "agent" && (!copied ? <>
            <div className="onboarding-hero onboarding-agent-hero"><img src={agentArt} alt="" /></div>
            <WizardHeading title={text.agentTitle} description={text.agentText} />
            {snapshot && !snapshot.server_status.running && <p className="onboarding-hint">{text.startServiceHint}</p>}
          </> : <>
            <WizardHeading title={text.agentCopiedTitle} description={text.agentCopiedText} />
            <div className="onboarding-gel onboarding-agent-scene" aria-hidden="true" {...gelPointer}>
              <div className="onboarding-agent-header"><i />{text.yourAgent}</div>
              <div className="onboarding-agent-body">
                <div className="onboarding-agent-message">{text.previewMessage}</div>
                <div className="onboarding-agent-slot">
                  <div className="onboarding-agent-typing"><i /><i /><i /></div>
                  <div className="onboarding-agent-reply"><CheckCircle2 size={16} />{text.previewReply}</div>
                </div>
              </div>
              <div className="onboarding-agent-input"><span>{text.previewMessage}…</span><i><Send size={16} /></i></div>
            </div>
            <button type="button" className="button ghost onboarding-recopy" disabled={busy || !snapshot} onClick={(event) => copyPrompt(event.currentTarget)}><Copy size={15} />{text.recopy}</button>
          </>)}
          {error && !tokenDialog && <p className="onboarding-error" role="alert"><AlertTriangle size={16} /><span>{error}</span></p>}
        </div>
      </div>
      <footer className="onboarding-gel onboarding-footer" {...gelPointer}>
        <div className="onboarding-step-meta">
          <span aria-live="polite">{stepLabel}</span>
          <span className="onboarding-step-track" role="progressbar" aria-label={stepLabel} aria-valuemin={0} aria-valuemax={order.length} aria-valuenow={stepNumber}>
            <span style={{ width: `${100 * stepNumber / order.length}%` }} />
          </span>
        </div>
        <div className="onboarding-actions">
          {step !== "welcome" && <button type="button" className="button soft onboarding-action" disabled={busy} onClick={back}><ArrowLeft size={16} />{text.back}</button>}
          {step === "welcome" && <button type="button" className="button primary onboarding-action" disabled={busy} onClick={() => go("database")}>{text.start}<ArrowRight size={16} /></button>}
          {step === "database" && <button type="button" className="button soft onboarding-action" disabled={busy} onClick={connectLater}>{text.connectLater}<ArrowRight size={16} /></button>}
          {step === "jdbc" && <button type="button" className="button primary onboarding-action onboarding-jdbc-next" onClick={continueJdbc}
            disabled={jdbcActionsBusy || !jdbcReady}>
            {text.continueConnect}<ArrowRight size={16} />
          </button>}
          {step === "connect" && <button type="submit" form="onboarding-connection" className={clsx("button primary onboarding-action", saved && "onboarding-action-done")}
            disabled={busy || !canConnect || (jdbc && !bundle && !saved)}>
            {action === "connect" ? <LoaderCircle className="onboarding-spin" size={16} /> : action === "connected" && <Check size={16} />}
            {action === "connect" ? text.connecting : action === "connected" ? text.connected : saved ? text.continueConnect : text.testAndConnect}
            {action !== "connect" && action !== "connected" && <ArrowRight size={16} />}
          </button>}
          {step === "agent" && <span className="onboarding-primary-wrap">
            {showGuide && <svg className="onboarding-guide" viewBox="0 0 134 94" aria-hidden="true">
              <g><path pathLength="1" d="M 8 13 C 68 9, 108 39, 116 76" /><path pathLength="1" d="M 105 67 Q 110 70, 116 76 Q 120 71, 121 62" /></g>
            </svg>}
            <button type="button" className={clsx("button primary onboarding-action", showGuide && "onboarding-nudge")}
              disabled={busy || (!copied && !snapshot)}
              onClick={(event) => copied ? void run("finish", () => onFinish(true)) : copyPrompt(event.currentTarget)}>
              {action === "copy" ? <LoaderCircle className="onboarding-spin" size={16} /> : !copied && <Copy size={16} />}
              {copied ? text.enter : text.copyPrompt}{copied && <ArrowRight size={16} />}
            </button>
          </span>}
        </div>
      </footer>
      <TokenDialog t={t} mode={tokenDialog === "create" ? "create" : null} name={tokenName} busy={busy} error={error}
        submitLabel={text.createAndCopy} onNameChange={(value) => { setTokenName(value); setError(""); }}
        onClose={closeTokenDialog} onCloseAutoFocus={restorePromptFocus} onSubmit={(event) => {
          event.preventDefault();
          const name = tokenName.trim();
          if (name) submitPromptToken({ name });
        }} />
      {snapshot && <PromptTokenDialog t={t} open={tokenDialog === "choose"} tokens={snapshot.access_tokens} connections={snapshot.config.connections}
        tools={snapshot.tools} busy={busy} error={error} onClose={closeTokenDialog} onCloseAutoFocus={restorePromptFocus}
        onSelect={(id) => submitPromptToken({ id })} />}
    </main>
  );
}
