# Streamline Studio for VS Code and compatible editors

Write SQL and DAX, explore Microsoft Fabric and Power BI, and trace a report visual back to the objects that feed it. Streamline Studio includes a native query engine, command-line tools and an MCP server.

[Documentation](https://github.com/Streamline-Analytics/streamline-studio#readme) · [Release notes](https://github.com/Streamline-Analytics/streamline-studio/releases) · [Report an issue](https://github.com/Streamline-Analytics/streamline-studio/issues)

## Trace a report in version 1.2

1. Open **Streamline Studio** from the Activity Bar. Add a connection or expand a connection you already use in the desktop app.
2. Under **Semantic Models**, right-click a model and choose **Trace Model End-to-End**. You can start from a Fabric SQL connection or a Power BI workspace. Both routes offer the same model commands.
3. Select a measure or visual in the diagram to follow its dependencies. Review **Fabric coverage** for definitions the account could not read and links that remain unresolved.
4. To include another source, run **End-to-End Lineage** and select the upstream connections. For Amazon Athena, choose the Glue databases to include. You can also attach local PBIP, TMDL, report and repository files.

Object Explorer groups Copy Jobs, pipelines, notebooks, reports, ML items and semantic models by type. A matching SQL endpoint shares the database row with its storage item. When an active filter hides the contents, click **Clear filter**.

The graph uses definitions and metadata your account can access. Dynamic SQL, runtime parameters and missing permissions can leave gaps. Power BI models can still be available when Fabric inventory is unavailable.

## Query and inspect

- Open a SQL or DAX query from Object Explorer. Execute a selection or a file, review the result grid, inspect a plan and export CSV, Excel or Parquet.
- Explore ER diagrams and view dependencies. Follow database-specific swimlanes through upstream code, tables, semantic models and report pages. Export an offline interactive HTML lineage pack.
- Inspect Power BI model size with VertiPaq Analyzer, open a local `.vpax` and run Best Practice Analyzer. Server timings, live tracing and live measure editing require appropriate XMLA access.
- Open **View Semantic Model Refresh History** to see past runs. **Reload** only reads history. **Trigger Refresh** asks for confirmation before it submits an on-demand request to Power BI. The panel tracks the request ID when available.
- For a failed refresh, expand **Details** to see the request ID and diagnostic codes. Compare the start time with the gateway logs if Power BI reports a data source error.
- Review DAX changes with a diff before applying them to a local TMDL project or a writable semantic model.

## Engines and editors

The 13 engines are Microsoft Fabric SQL, SQL Server, Power BI semantic models, Amazon Athena, Snowflake, Databricks, PostgreSQL, BigQuery, DuckDB, MySQL, ClickHouse, Trino and SQLite.

Install from [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=streamline-analytics.streamline-studio) or [Open VSX](https://open-vsx.org/extension/streamline-analytics/streamline-studio). For manual installation in VS Code, Cursor or another compatible editor, choose **Extensions → Install from VSIX** and select the package for your OS and CPU. Native packages cover macOS, Windows and Linux on x64 and ARM64. The bundled binary runs on the extension host. For a remote workspace, choose the host platform.

## Connections and AI tools

Connection metadata is shared with the desktop app and CLI when they use the same local data directory. Credentials use the operating system’s credential store. **Connect Fabric** requests separate access if the current session cannot read Fabric metadata.

The extension registers 14 language model tools in supporting editors. You can also run `streamline mcp`. Query tools default to read-only access. Review [the agent reference](https://github.com/Streamline-Analytics/streamline-studio/blob/main/docs/AGENT-REFERENCE.md) for commands, permissions and configuration.

Generated query tabs use local scratch files by default. Turn off `streamline.scratchQueryFiles` for untitled editors. Set `streamline.binaryPath` only when you want to supply your own compatible CLI.

## License

Source code uses the [Microsoft Public License](https://github.com/Streamline-Analytics/streamline-studio/blob/main/LICENSE). Streamline Studio and Streamline Analytics names, logos and icons are reserved under the [trademark policy](https://github.com/Streamline-Analytics/streamline-studio/blob/main/TRADEMARKS.md).
