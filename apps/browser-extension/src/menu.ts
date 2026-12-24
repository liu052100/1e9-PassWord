import "@1e9pw/ui-shared/tokens.css";
import { mount } from "svelte";
import MenuApp from "./MenuApp.svelte";

export default mount(MenuApp, { target: document.getElementById("app")! });
