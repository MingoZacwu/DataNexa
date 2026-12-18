import emptyStateArt from "../../../resources/states/empty-state.png";
import emptyStateDarkArt from "../../../resources/states/empty-state-dark.png";
import { useDarkTheme } from "../../app/theme";

export function AccessListEmpty({ label }: { label: string }) {
  const dark = useDarkTheme();
  return (
    <div className="access-list-empty">
      <img src={dark ? emptyStateDarkArt : emptyStateArt} alt="" draggable={false} />
      <p>{label}</p>
    </div>
  );
}
