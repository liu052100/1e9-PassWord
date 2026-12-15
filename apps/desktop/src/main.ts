import "@1e9pw/ui-shared/tokens.css";
import "@1e9pw/ui-shared/layout.css";
import { mount } from "svelte";
import App from "./App.svelte";

const app = mount(App, {
  target: document.getElementById("app")!
});

export default app;
