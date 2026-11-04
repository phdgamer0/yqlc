// VS Code client for the YQL language server (`yqlc lsp`, LSP over stdio).
//
// The server needs the real file path of each document, because database paths such as
// `#Music = sqlite("../test_db/Chinook_Sqlite.sqlite");` are relative to the .yql file. The
// document selector therefore only covers `file:` documents, whose URIs carry that path.

import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;

function serverPath(): string {
  const configured = vscode.workspace.getConfiguration("yql").get<string>("serverPath");
  const path = configured?.trim();
  return path ? path : "yqlc";
}

function createClient(): LanguageClient {
  const command = serverPath();
  const executable = { command, args: ["lsp"], transport: TransportKind.stdio };
  const serverOptions: ServerOptions = { run: executable, debug: executable };

  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: "file", language: "yql" }],
    outputChannelName: "YQL Language Server",
    synchronize: {
      configurationSection: "yql",
    },
  };

  return new LanguageClient("yql", "YQL Language Server", serverOptions, clientOptions);
}

async function startClient(): Promise<void> {
  client = createClient();
  try {
    await client.start();
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const choice = await vscode.window.showErrorMessage(
      `Could not start the YQL language server (\`${serverPath()} lsp\`): ${message}. ` +
        "Install yqlc or set `yql.serverPath`.",
      "Open Settings",
    );
    if (choice === "Open Settings") {
      await vscode.commands.executeCommand("workbench.action.openSettings", "yql.serverPath");
    }
  }
}

async function stopClient(): Promise<void> {
  const current = client;
  client = undefined;
  if (current && current.isRunning()) {
    await current.stop();
  }
}

async function restartClient(): Promise<void> {
  await stopClient();
  await startClient();
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  context.subscriptions.push(
    vscode.commands.registerCommand("yql.restartServer", restartClient),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration("yql.serverPath")) {
        void restartClient();
      }
    }),
  );
  await startClient();
}

export async function deactivate(): Promise<void> {
  await stopClient();
}
