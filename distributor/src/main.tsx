import React from "react";
import ReactDOM from "react-dom/client";
import App from "./app";
// The launcher's design tokens and controls (shared look), then the Distributor's layout.
import "../../src/app.css";
import "./app.css";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
