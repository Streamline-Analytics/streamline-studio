# Streamline Studio changelog

## 1.2.1

### CLI and editor RPC

- Fixed missing and out-of-order replies when clients send several requests to `streamline rpc` without waiting between calls. The server now flushes one reply per request in input order and finishes pending replies when stdin closes.
- Handlers still run concurrently so a client can send a stop request during a trace. A slow request can delay later replies.
- Run `streamline rpc --help` to list all 63 methods. Profile errors now identify the four required fields. The [RPC reference](https://github.com/Streamline-Analytics/streamline-studio/blob/v1.2.1/docs/AGENT-REFERENCE.md#rpc-sidecar) includes a working SQLite example and shows how to reuse a saved connection with `execute_query`.

The VS Code, Cursor and Antigravity extension bundles the same fix. Homebrew CLI users can update with `brew update && brew upgrade streamline`.

## 1.2.0

### From a report visual to its sources

- Explore Fabric Copy Jobs, notebooks, pipelines, semantic models, reports and ML items from Fabric SQL or Power BI. Matching SQL endpoints and storage items share a row. The explorer keeps Power BI content available when Fabric discovery is restricted.
- Expand a semantic model under Fabric and use the same model actions as a Power BI connection. Choose a workspace when a database name matches several workspaces.
- Model browsing and refresh history follow the tenant and account that opened the Fabric workspace. History uses the workspace and model IDs directly, and explains missing permissions if Power BI declines the request.
- **Trigger Refresh** requests a standard Power BI refresh after confirmation. Desktop and editor panels show the request ID when available and follow its progress in history. If the service never lists a matching run, Studio leaves the result unconfirmed.
- Failed refreshes show the underlying gateway message when available. Expand **Details** for the request ID, error codes and attempt information. The CLI and MCP also return selected diagnostic fields in place of the raw service exception.
- Add an Amazon Athena source alongside Fabric and choose databases from Glue. Retry discovery after signing in without losing the trace setup.
- Trace Copy Jobs and review definition coverage. Locate duplicate chart titles by report and page. Follow dependencies across database-specific lanes, including Bronze and Silver in one workspace.
- Review unresolved references separately from catalog objects. SQL previews use the original connection, database and identifier. Dynamic expressions and restricted metadata can still leave gaps.

### Desktop

- Start a query with an example for the selected engine. Browsing another connection leaves existing files, edits and results attached to their original source.
- Keep cross-stack traces, measure lineage, ER diagrams and VertiPaq alongside query tabs. Switching tabs preserves the graph, zoom, selection and editor undo history for the session.
- Find commands with **Tools** or **Ctrl+Shift+P** (**⌘⇧P** on macOS). Trace setup folds away after the first successful run. Use **Add source** or **Trace setup** to adjust it.
- Clear a filter directly from an empty catalog. Tree icons keep their size as the explorer narrows. The welcome screen, toolbar and favicon use the app icon, with a short animation that respects reduced motion.
- Browse large diagrams and definitions without clipping the final nodes or leaving sticky code headers on screen.
- DuckDB diagrams read views and columns in one transaction so file locks on Windows no longer hide downstream relationships.

### Extension, CLI and MCP

- Use matching Fabric folders, model actions, source pickers and lineage grouping in the extension. Cancelling a trace leaves independent traces running.
- List Fabric inventory with stable item identifiers, focus traces by ID and request a full SQL catalog with `--sql-max-objects 0`. Use `--headless-azure` for supported metadata checks with a matching signed-in Azure CLI identity.
- Improved read-only query checks, credential handling, tenant selection, local file safety and error reporting. Connections and explorer ordering remain shared across local tools.

### Packages

- macOS universal DMG, Windows x64 MSI, Windows x64 and ARM64 installers and portable ZIPs, Linux x64 and ARM64 Debian packages, and Linux x64 AppImage.
- Both Linux architectures now use Ubuntu 24.04 as the build baseline. This fixes the x64 AppImage startup failure on Ubuntu 24.04 caused by newer bundled libraries.
- Windows installers contain the same signed app as the portable ZIPs. Power BI Desktop registration now points to the installed executable.
- The universal Mac app has an ad hoc signature for integrity checks. This release lacks Apple notarization, so Gatekeeper may block the download.
- Native CLI and MCP binaries on all six OS and CPU combinations. Windows portable ZIPs include the CLI. The extension includes the matching native binary on Visual Studio Marketplace and Open VSX.

## 1.1.0

Added runtime catalog lineage, automatic SQL attachment, column-level spotlighting, local timestamps, sign-in retry and connection ordering.

## 1.0.1

Fixed read-only classification of SQL expressions that use scalar `REPLACE()`.

## 1.0.0

Added report wireframes, upstream code discovery, measure authoring, model snapshots and CI quality checks.

[Earlier releases](https://github.com/Streamline-Analytics/streamline-studio/releases)
