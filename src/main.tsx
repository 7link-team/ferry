import { ClientUpdates } from "./app/ClientUpdates";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import {PlatformFrame} from "./app/PlatformFooter";
import "./shared/i18n/i18n";
import { initLocale } from "./shared/i18n/locale";
import { initTheme } from "./shared/theme/theme";
import { Toaster } from "./shared/ui/sonner";
import { ActivityProgress } from "./shared/ui/ActivityProgress";
import { beginRoute } from "./shared/api/progress";
import { RecoveryBoundary, watchStaleBuild } from "./app/RecoveryBoundary";
import "./style.css";

// Before React mounts, so the first paint is already the chosen theme and
// there is no flash of the wrong palette.
initTheme();
initLocale();
beginRoute(location.pathname + location.search);
watchStaleBuild();

createRoot(document.getElementById("root")!).render(
  <>
    <ActivityProgress />
    <RecoveryBoundary><PlatformFrame><App /></PlatformFrame></RecoveryBoundary>
    <ClientUpdates />
    <Toaster />
  </>,
);
