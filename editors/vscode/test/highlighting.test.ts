import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import oniguruma from 'vscode-oniguruma'
import textmate from 'vscode-textmate'

import manifest from '../package.json'

const root = join(import.meta.dir, '..')

test('the packaged grammar colors a string with an interpolation and a comment', async () => {
  await oniguruma.loadWASM(readFileSync(require.resolve('vscode-oniguruma/release/onig.wasm')))
  const [contributed] = manifest.contributes.grammars
  const registry = new textmate.Registry({
    onigLib: Promise.resolve(oniguruma),
    loadGrammar: async (scope) => {
      expect(scope).toBe(contributed.scopeName)
      const path = join(root, contributed.path)
      return textmate.parseRawGrammar(readFileSync(path, 'utf8'), path)
    },
  })
  const grammar = await registry.loadGrammar(contributed.scopeName)
  const line = 'let url = "http://#{host}" # local'
  const scopeOf = (text: string) => {
    const start = line.indexOf(text)
    return grammar!
      .tokenizeLine(line, textmate.INITIAL)
      .tokens.find((token) => token.startIndex <= start && start < token.endIndex)!
      .scopes.join(' ')
  }
  expect(scopeOf('let')).toContain('storage.type.let.stav')
  expect(scopeOf('http')).toEndWith('string.quoted.double.stav')
  expect(scopeOf('host')).toEndWith('variable.other.stav')
  expect(scopeOf('# local')).toEndWith('comment.line.number-sign.stav')
})
