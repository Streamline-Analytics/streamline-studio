import React, { useEffect, useState } from "react";
import Editor, { loader, OnMount } from "@monaco-editor/react";

let monacoInitPromise: Promise<void> | null = null;

// Load the editor and its offline grammars when the first tab opens.
function ensureMonacoLoaded(): Promise<void> {
  if (!monacoInitPromise) {
    monacoInitPromise = (async () => {
      const [monaco, workerMod] = await Promise.all([
        import("monaco-editor/esm/vs/editor/edcore.main"),
        import("monaco-editor/esm/vs/editor/editor.worker?worker"),
        import("monaco-editor/esm/vs/basic-languages/sql/sql.contribution"),
        import("monaco-editor/esm/vs/basic-languages/msdax/msdax.contribution"),
        import("monaco-editor/esm/vs/basic-languages/python/python.contribution"),
        import("monaco-editor/esm/vs/language/json/monaco.contribution"),
      ]);
      // Fabric definitions need syntax highlighting only. No schema downloads.
      monaco.languages.json.jsonDefaults.setModeConfiguration({ tokens: true });
      const EditorWorker = workerMod.default;
      (self as unknown as { MonacoEnvironment?: { getWorker: () => Worker } }).MonacoEnvironment = {
        getWorker() {
          return new EditorWorker();
        },
      };
      loader.config({ monaco: monaco as unknown as typeof import("monaco-editor") });
    })();
  }
  return monacoInitPromise;
}

export interface SqlCodeEditorProps {
  tabId: string;
  height?: string;
  language: string;
  theme: string;
  value: string;
  onChange: (value: string | undefined) => void;
  onMount: OnMount;
  options: Record<string, unknown>;
}

const SqlCodeEditor: React.FC<SqlCodeEditorProps> = ({
  tabId,
  height = "100%",
  language,
  theme,
  value,
  onChange,
  onMount,
  options,
}) => {
  const [ready, setReady] = useState(false);

  useEffect(() => {
    let alive = true;
    void ensureMonacoLoaded().then(() => {
      if (alive) setReady(true);
    });
    return () => {
      alive = false;
    };
  }, []);

  if (!ready) {
    return (
      <div
        style={{
          height,
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          color: "var(--text-muted)",
          fontSize: 12,
        }}
      >
        Loading editor...
      </div>
    );
  }

  return (
    <Editor
      path={`streamline://tabs/${tabId}`}
      keepCurrentModel
      height={height}
      language={language}
      theme={theme}
      value={value}
      onChange={onChange}
      onMount={onMount}
      options={options}
    />
  );
};

export default SqlCodeEditor;
