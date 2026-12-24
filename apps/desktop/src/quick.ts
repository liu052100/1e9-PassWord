import "@1e9pw/ui-shared/tokens.css";
import "@1e9pw/ui-shared/layout.css";
import { mount } from "svelte";
import QuickApp from "./QuickApp.svelte";

export default mount(QuickApp, { target: document.getElementById("app")! });
