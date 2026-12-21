import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { api, message, type ProjectInfo } from "./api";
import Home from "./Home";
import Editor from "./Editor";
import NovelEditor from "./NovelEditor";
import Settings from "./Settings";
import "./style.css";

type View = { name: "home" } | { name: "project"; project: ProjectInfo } | { name: "settings"; back: View };

function App() {
  const [view, setView] = useState<View>({ name: "home" });
  const [fatal, setFatal] = useState<string | null>(null);

  useEffect(() => {
    // The browser's own menu has nothing useful in this app.
    const block = (e: MouseEvent) => {
      if (!(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement)) e.preventDefault();
    };
    window.addEventListener("contextmenu", block);
    return () => window.removeEventListener("contextmenu", block);
  }, []);

  const openSettings = () => setView((v) => ({ name: "settings", back: v }));
  if (fatal) return <div className="page error">{fatal}</div>;
  switch (view.name) {
    case "home":
      return <Home onOpen={(project) => setView({ name: "project", project })} onSettings={openSettings} />;
    case "project": {
      const Ed = view.project.kind === "novel" ? NovelEditor : Editor;
      return (
        <Ed
          key={view.project.dir}
          project={view.project}
          onClose={() => {
            api.closeProject().catch((e) => setFatal(message(e)));
            setView({ name: "home" });
          }}
          onSettings={openSettings}
          onProfile={(profile) => setView({ name: "project", project: { ...view.project, profile } })}
        />
      );
    }
    case "settings":
      return <Settings onBack={() => setView(view.back)} />;
  }
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
