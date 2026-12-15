import "@1e9pw/ui-shared/tokens.css";
import "@1e9pw/ui-shared/layout.css";
import { mount } from "svelte";
import PopupApp from "./PopupApp.svelte";

const app = mount(PopupApp, {
  target: document.getElementById("app")!
});

export default app;
