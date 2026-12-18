import clsx from "clsx";
import { formatBytes } from "../../app/utils";
import type { I18nMessages } from "../../i18n";
import type { JdbcInstallProgress, JdbcRuntimeInstallProgress } from "../../types";

export function JdbcInstallProgressView({ t, progress }: { t: I18nMessages; progress: JdbcInstallProgress }) {
  const label = {
    preparing: t.settings.jdbcInstallPreparing,
    downloading: t.settings.jdbcInstallDownloading,
    copying: t.settings.jdbcInstallCopying,
    verifying: t.settings.jdbcInstallVerifying,
    inspecting: t.settings.jdbcInstallInspecting,
    finalizing: t.settings.jdbcInstallFinalizing
  }[progress.phase];
  return <JdbcProgress label={label} percent={progress.progress} details={progress.progress === null ? t.settings.jdbcInstallInProgress : `${progress.progress}%`} />;
}

export function JdbcRuntimeProgressView({ t, progress }: { t: I18nMessages; progress: JdbcRuntimeInstallProgress }) {
  const label = {
    preparing: t.settings.jdbcRuntimePreparing,
    downloading: t.settings.jdbcRuntimeDownloading,
    verifying: t.settings.jdbcRuntimeVerifying,
    extracting: t.settings.jdbcRuntimeExtracting,
    finalizing: t.settings.jdbcRuntimeFinalizing
  }[progress.phase];
  const details = progress.total_bytes ? `${formatBytes(progress.downloaded_bytes)} / ${formatBytes(progress.total_bytes)}`
    : progress.progress == null ? t.settings.jdbcInstallInProgress : `${progress.progress}%`;
  return <JdbcProgress label={label} percent={progress.progress ?? null} details={details} runtime />;
}

function JdbcProgress({ label, percent, details, runtime }: { label: string; percent: number | null; details: string; runtime?: boolean }) {
  return (
    <div className={clsx("jdbc-install-progress", runtime && "jdbc-runtime-progress")} aria-live="polite">
      <div className="jdbc-install-progress-heading"><span>{label}</span><span>{details}</span></div>
      <div className={clsx("update-progress", percent === null && "indeterminate")} role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
        <span style={{ width: percent === null ? "22%" : `${percent}%` }} />
      </div>
    </div>
  );
}
