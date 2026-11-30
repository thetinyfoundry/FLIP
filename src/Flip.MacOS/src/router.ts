import { mountGazeOrbView } from "./views/GazeOrbView";
import { mountPreviewView } from "./views/PreviewView";
import { mountSettingsHubView } from "./views/SettingsHubView";
import { mountWelcomeView } from "./views/WelcomeView";
import { mountWheelView } from "./views/WheelView";

export type RouteName = "wheel" | "hub" | "preview" | "welcome" | "gaze";

export function resolveRoute(hash = window.location.hash): RouteName {
  const clean = hash.replace(/^#/, "").trim().toLowerCase();
  switch (clean) {
    case "hub":
    case "settings":
      return "hub";
    case "preview":
      return "preview";
    case "welcome":
      return "welcome";
    case "gaze":
      return "gaze";
    case "wheel":
    default:
      return "wheel";
  }
}

export async function startRouter(appRoot: HTMLElement): Promise<void> {
  const route = resolveRoute();
  const isTransparent = route === "wheel" || route === "gaze";
  document.documentElement.classList.toggle("transparent-window", isTransparent);

  switch (route) {
    case "hub":
      await mountSettingsHubView(appRoot);
      break;
    case "preview":
      await mountPreviewView(appRoot);
      break;
    case "welcome":
      await mountWelcomeView(appRoot);
      break;
    case "gaze":
      await mountGazeOrbView(appRoot);
      break;
    case "wheel":
    default:
      await mountWheelView(appRoot);
      break;
  }
}
