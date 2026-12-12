import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./app/App";
import "./index.css";
import "./app/shell.css";
import "./app/home.css";
import "./app/music-pages.css";
import "./app/player.css";
import "./app/collections.css";
import "./app/polish.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
