import "./styles/app.css";
import "./styles/wheel.css";
import { startRouter } from "./router";

const app = document.getElementById("app");
if (app) {
  void startRouter(app);
}
