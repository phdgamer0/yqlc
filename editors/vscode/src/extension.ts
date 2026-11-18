// VS Code client for the YQL language server (`yqlc lsp`, LSP over stdio).
//
// The server needs the real file path of each document, because database paths such as
// `#Music = sqlite("../test_db/Chinook_Sqlite.sqlite");` are relative to the .yql file. The
// document selector therefore only covers `file:` documents, whose URIs carry that path.

import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";
import { extendMarkdownIt } from "./highlight";

let client: LanguageClient | undefined;

function serverPath(): string {
  const configured = vscode.workspace.getConfiguration("yql").get<string>("serverPath");
  const value = configured?.trim();
  return value ? value : "yqlc";
}

function isFile(p: string): boolean {
  try {
    return fs.statSync(p).isFile();
  } catch {
    return false;
  }
}

// Turns the setting into a program to start. A leading `~` is expanded. A bare name is looked
// up on PATH, and then in ~/.cargo/bin, because `cargo install` puts yqlc there and editors
// started from a desktop launcher often do not have it on their PATH.
function resolveServer(setting: string): string {
  let cmd = setting;
  if (cmd === "~" || cmd.startsWith("~/")) {
    cmd = path.join(os.homedir(), cmd.slice(1));
  }
  if (cmd.includes("/") || cmd.includes("\\")) {
    return cmd;
  }
  const exts = process.platform === "win32" ? [".exe", ""] : [""];
  const dirs = (process.env.PATH ?? "").split(path.delimiter).filter((d) => d.length > 0);
  dirs.push(path.join(os.homedir(), ".cargo", "bin"));
  for (const dir of dirs) {
    for (const ext of exts) {
      const candidate = path.join(dir, cmd + ext);
      if (isFile(candidate)) {
        return candidate;
      }
    }
  }
  return cmd;
}

function createClient(): LanguageClient {
  const command = resolveServer(serverPath());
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
      `Could not start the YQL language server (\`${resolveServer(serverPath())} lsp\`): ${message}. ` +
        "Install yqlc with `cargo install --path .`, or set `yql.serverPath` to the full path of the yqlc binary " +
        "(a program path, not a `cargo run` command).",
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

// The Markdown preview activates the extension too (for `yql` code blocks); the language
// server starts only once a YQL document is open.
export async function activate(context: vscode.ExtensionContext): Promise<{ extendMarkdownIt: typeof extendMarkdownIt }> {
  context.subscriptions.push(
    vscode.commands.registerCommand("yql.restartServer", restartClient),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration("yql.serverPath") && client) {
        void restartClient();
      }
    }),
    vscode.workspace.onDidOpenTextDocument((doc) => {
      if (doc.languageId === "yql" && !client) {
        void startClient();
      }
    }),
  );
  if (vscode.workspace.textDocuments.some((doc) => doc.languageId === "yql")) {
    await startClient();
  }
  return { extendMarkdownIt };
}

export async function deactivate(): Promise<void> {
  await stopClient();
}
