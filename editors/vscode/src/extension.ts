import { execFile } from 'node:child_process'
import { homedir } from 'node:os'
import { promisify } from 'node:util'

import { env, Uri, window, workspace } from 'vscode'
import { LanguageClient } from 'vscode-languageclient/node'

const installation = 'https://github.com/laft-linux/stav/blob/main/docs/guide/installation.md'

let client: LanguageClient | undefined

/** Starts `stav lsp`, or says how to install `stav` when it does not run. */
export async function activate(): Promise<void> {
  const command = workspace.getConfiguration('stav').get<string>('path', 'stav')
  // The default directory is the opened folder, where some systems look for
  // a command before the PATH. A folder must not supply the program.
  const options = { cwd: homedir() }
  try {
    await promisify(execFile)(command, ['--version'], options)
  } catch {
    void offerInstallation(command)
    return
  }
  client = new LanguageClient(
    'stav',
    'Stav',
    { command, args: ['lsp'], options },
    { documentSelector: [{ scheme: 'file', language: 'stav' }] },
  )
  await client.start()
}

/** Stops the server when the editor closes or the extension is disabled. */
export async function deactivate(): Promise<void> {
  await client?.stop()
}

async function offerInstallation(command: string): Promise<void> {
  const open = 'Open installation page'
  const message = `\`${command}\` does not run. Install Stav or set \`stav.path\`, then reload the window.`
  if ((await window.showErrorMessage(message, open)) === open) {
    await env.openExternal(Uri.parse(installation))
  }
}
