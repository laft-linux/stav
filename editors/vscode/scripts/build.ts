// Builds the extension into `dist/` and packs it as `stav.vsix`, the archive
// that the editor installs.

import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

import { strToU8, zipSync } from 'fflate'

const root = join(import.meta.dir, '..')
const manifest = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'))

rmSync(join(root, 'dist'), { recursive: true, force: true })
mkdirSync(join(root, 'dist'))
copyFileSync(
  join(root, '../../docs/.vitepress/stav.tmLanguage.json'),
  join(root, 'dist/stav.tmLanguage.json'),
)
await Bun.build({
  entrypoints: [join(root, 'src/extension.ts')],
  outdir: join(root, 'dist'),
  target: 'node',
  format: 'cjs',
  external: ['vscode'],
})

const contentTypes = `<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension=".json" ContentType="application/json"/>
  <Default Extension=".js" ContentType="application/javascript"/>
  <Default Extension=".vsixmanifest" ContentType="text/xml"/>
</Types>
`

const vsixManifest = `<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id="${manifest.name}" Version="${manifest.version}" Publisher="${manifest.publisher}"/>
    <DisplayName>${manifest.displayName}</DisplayName>
    <Description xml:space="preserve">${manifest.description}</Description>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="${manifest.engines.vscode}"/>
    </Properties>
  </Metadata>
  <Installation>
    <InstallationTarget Id="Microsoft.VisualStudio.Code"/>
  </Installation>
  <Dependencies/>
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/>
  </Assets>
</PackageManifest>
`

const files = ['package.json', 'language-configuration.json', 'dist/extension.js', 'dist/stav.tmLanguage.json']
const archive = zipSync({
  '[Content_Types].xml': strToU8(contentTypes),
  'extension.vsixmanifest': strToU8(vsixManifest),
  ...Object.fromEntries(files.map((file) => [`extension/${file}`, readFileSync(join(root, file))])),
})
writeFileSync(join(root, 'stav.vsix'), archive)
