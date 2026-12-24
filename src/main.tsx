import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary
      fallback={(retry) => (
        <div className="empty">
          <p>See Bar couldn't draw the panel. Your keys are safe in the vault.</p>
          <button className="btn primary" onClick={retry}>Try again</button>
        </div>
      )}
    >
      <App />
    </ErrorBoundary>
  </React.StrictMode>,
);
