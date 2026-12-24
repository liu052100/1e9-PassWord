import "@1e9pw/ui-shared/tokens.css";
import { mount } from "svelte";
import SaveApp from "./SaveApp.svelte";

export default mount(SaveApp, { target: document.getElementById("app")! });
