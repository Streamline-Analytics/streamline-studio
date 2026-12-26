declare module "monaco-editor/esm/vs/editor/edcore.main" {
  import type * as monaco from "monaco-editor";
  export = monaco;
}
declare module "monaco-editor/esm/vs/editor/editor.worker?worker" {
  const EditorWorker: { new (): Worker };
  export default EditorWorker;
}
declare module "monaco-editor/esm/vs/basic-languages/sql/sql.contribution";
declare module "monaco-editor/esm/vs/basic-languages/msdax/msdax.contribution";
declare module "monaco-editor/esm/vs/basic-languages/python/python.contribution";
declare module "monaco-editor/esm/vs/language/json/monaco.contribution";
