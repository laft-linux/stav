import { beforeEach, expect, mock, test } from 'bun:test'
import { spawn } from 'node:child_process'
import { join } from 'node:path'

import type { Executable } from 'vscode-languageclient/node'

let path: string
let messages: string[]
let opened: string[]
let started: Executable[]

mock.module('vscode', () => ({
  env: { openExternal: async (uri: string) => opened.push(uri) },
  Uri: { parse: (uri: string) => uri },
  window: {
    showErrorMessage: async (message: string, action: string) => {
      messages.push(message)
      return action
    },
  },
  workspace: { getConfiguration: () => ({ get: () => path }) },
}))

mock.module('vscode-languageclient/node', () => ({
  LanguageClient: class {
    constructor(_id: string, _name: string, private server: Executable) {}
    async start() {
      started.push(this.server)
    }
  },
}))

const { activate } = await import('../src/extension')

beforeEach(() => {
  messages = []
  opened = []
  started = []
})

test('the configured command starts a language server', async () => {
  path = process.env.STAV ?? 'stav'
  await activate()
  expect(messages).toEqual([])
  expect(started).toHaveLength(1)

  const { command, args, options } = started[0]
  const server = spawn(command, args!, options!)
  const request = JSON.stringify({
    jsonrpc: '2.0',
    id: 1,
    method: 'initialize',
    params: { capabilities: {} },
  })
  server.stdin.end(`Content-Length: ${Buffer.byteLength(request)}\r\n\r\n${request}`)
  const reply = await new Response(server.stdout as never).text()
  expect(reply).toContain('"name":"stav-lsp"')
})

test('a missing command shows one message that links the installation page', async () => {
  path = join(import.meta.dir, 'no-such-stav')
  await activate()
  expect(started).toEqual([])
  expect(messages).toHaveLength(1)
  expect(messages[0]).toContain(path)
  expect(opened).toEqual([expect.stringContaining('docs/guide/installation.md')])
})
