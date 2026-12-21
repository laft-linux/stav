
## [0.5.0](https://github.com/laft-linux/stav/compare/v0.4.0...v0.5.0) - 2026-12-21

### ⛰️  Features

- *(eval)* Let a part's defaults override the parts it includes - ([eb98e4d](https://github.com/laft-linux/stav/commit/eb98e4dbae1a5c8ff43a7e18e07a25f5d15a275c))
- *(interface)* Expose host directives to embedders - ([b398349](https://github.com/laft-linux/stav/commit/b3983497b4e9cb19188a5e059c0057630922476d))
- *(lang)* Move files to the next edition with stav fix - ([7c1f82b](https://github.com/laft-linux/stav/commit/7c1f82b500c73f94e0b78742155a7517e231cf21))
- *(lang)* Bound editions in roots, interfaces and the renderer - ([0b78ecd](https://github.com/laft-linux/stav/commit/0b78ecd15bbb94c71c34bf2204e969db4d913007))
- *(lang)* Let files of different editions form one program - ([f527e00](https://github.com/laft-linux/stav/commit/f527e00540a241366344d1f595ccf50b34c501b0))
- *(lang)* [**breaking**] Add a first-class Bytes type - ([e45d0ed](https://github.com/laft-linux/stav/commit/e45d0ed619e6b7dc0ca3fdac46b2701c28e69aca))
- *(lexer)* [**breaking**] Read the edition directive of every source file - ([5495d7d](https://github.com/laft-linux/stav/commit/5495d7d028d4f28caa888abd8266d98f1327fe46))

  A `#! edition` comment at the top of a file is now
  a directive, and indented `#!` lines in interface sources are read
  as directives.

- *(packages)* [**breaking**] Migrate the lock to stav.lock.stav - ([a3b7545](https://github.com/laft-linux/stav/commit/a3b75450b4856d9def7ec8add1c63fefd1a179e9))
- *(packages)* [**breaking**] Rename the manifest to stav.pkg.stav - ([cbc7d61](https://github.com/laft-linux/stav/commit/cbc7d611699d6e0e74b19d0de9ce87682ba73b0c))
- *(render)* Write editable Stav source and attribute expressions - ([9f54a4e](https://github.com/laft-linux/stav/commit/9f54a4e8a3ef01b32f680842cc133e69727fdc38))
- *(render)* Write checked values as canonical Stav source - ([a72397d](https://github.com/laft-linux/stav/commit/a72397d684d6ec5bb931ca8725f5c637966a3897))

### 🐛 Bug Fixes

- *(check)* Expand each type once when collecting default deps - ([5303b8d](https://github.com/laft-linux/stav/commit/5303b8dff5843036fc89046cacdad93c37e4eccf))
- *(eval)* Name bytes in len errors and price frozen slots first - ([92c9e25](https://github.com/laft-linux/stav/commit/92c9e25ac3042b103e70ed9902f024783d9360da))
- *(eval)* [**breaking**] Read document fields by their output keys - ([1d5612b](https://github.com/laft-linux/stav/commit/1d5612b288badd161a3550889b1df296c4a7ef12))

  JSON and TOML documents that use a renamed field's
  source name or supply a hidden field now give err. Use the visible
  field's declared output key and omit hidden fields. A document field
  that violates its refinement now stops evaluation with E0803.

- *(packages)* Build path dependency selection on Rust 1.89 - ([5d59571](https://github.com/laft-linux/stav/commit/5d595719c827282be42147a143b3260d1c873601))

### 🧪 Testing

- *(edition)* Freeze the corpus of edition 1 - ([a7122cd](https://github.com/laft-linux/stav/commit/a7122cd7e65f7b91a09b66d590c7dfd9b4eb4c4f))

## [0.4.0](https://github.com/laft-linux/stav/compare/v0.3.0...v0.4.0) - 2026-12-11

### ⛰️  Features

- *(check)* Refuse symbols outside a complete set of values - ([78b5290](https://github.com/laft-linux/stav/commit/78b52902abbc7b685e02ee62b145ce58912b4193))
- *(check)* Let a host reject attributes set twice in one body - ([4f288e3](https://github.com/laft-linux/stav/commit/4f288e3622d56e7496409df6f852a881bfe623a2))
- *(interface)* Read symbol values from labels or paths - ([9660f9c](https://github.com/laft-linux/stav/commit/9660f9c783bdb84e823e16b8dc93294fbbab7299))
- *(lsp)* [**breaking**] Complete list elements and symbol values - ([bf0d6c9](https://github.com/laft-linux/stav/commit/bf0d6c946a4c989dec338458bc2144b96f6ea8cf))

### 🐛 Bug Fixes

- *(eval)* Stop with E0619 at unchecked defaults - ([7141af1](https://github.com/laft-linux/stav/commit/7141af1bdbf32cc2fadc7b9fbd6d76357bda9d5a))

## [0.3.0](https://github.com/laft-linux/stav/compare/v0.2.0...v0.3.0) - 2026-12-04

### ⛰️  Features

- *(api)* [**breaking**] Build a RootSpec with RootSpec::new - ([9c2fa8d](https://github.com/laft-linux/stav/commit/9c2fa8dd8b40325a1315d2d6bc470585b9a40419))

  Hosts build a `RootSpec` with `RootSpec::new(root_struct, entries, import_roots)` instead of a struct
  literal, and assign its public fields afterwards if they need to. The
  field `root_struct` is now an `Option<String>`, and a root without a
  root struct fails the check with E0710.

- *(ast)* Expose the doc comment of a node - ([d19e67e](https://github.com/laft-linux/stav/commit/d19e67e093f5859e0e977c22db9a2cdc93f7f7bd))
- *(check)* Add method-call syntax - ([20599de](https://github.com/laft-linux/stav/commit/20599de3e663b1c810f5efd431ed19507cbcaaa8))
- *(check)* Warn about doc comments that document nothing - ([66d95b0](https://github.com/laft-linux/stav/commit/66d95b02cb7fce30788ac6598d926414976b1724))
- *(check)* [**breaking**] Declare type aliases - ([3a52b90](https://github.com/laft-linux/stav/commit/3a52b90fb72ffc2adc18e4b457e7305c0a0156db))

  Type X = Y with an uppercase Y declared a sum with
  one variant Y. It now declares an alias of the type Y, which is E0302
  when no type has that name. Write type X = | Y for a sum with one
  variant.

- *(check)* Suggest true and false for misspelled bools - ([0558eed](https://github.com/laft-linux/stav/commit/0558eeded13070910911559f96cf199c73b62a05))
- *(check)* Tell builtin type names apart - ([76727c3](https://github.com/laft-linux/stav/commit/76727c3b6c863da8e8d0a8d9453c0cc75a02c731))
- *(cli)* Show the build commit in stav --version - ([3939f30](https://github.com/laft-linux/stav/commit/3939f3001a9fca20c51596955311206668a1626f))
- *(cli)* Add stav explain - ([b722086](https://github.com/laft-linux/stav/commit/b722086138d0a22af6d50ea3578398107b44c41a))
- *(explain)* Explain diagnostic codes from the reference - ([1e4e265](https://github.com/laft-linux/stav/commit/1e4e26598624cefb626e27a9125c549795c1e69d))
- *(host)* [**breaking**] Add the host function registry - ([ba5bd4e](https://github.com/laft-linux/stav/commit/ba5bd4ec6d0bbef10cafa3c9c13543da784d8cce))

  Host has a private field for its registrations.

- *(lexer)* [**breaking**] Let a symbol word carry a brace group - ([11fef8e](https://github.com/laft-linux/stav/commit/11fef8e4b87208436f8fc23bd920af6228ffcb98))
- *(lsp)* Add the language server as stav lsp - ([9ea0cf4](https://github.com/laft-linux/stav/commit/9ea0cf445c57a7b7c33c75a31613c92b61c88936))
- *(lsp)* Serve semantic tokens - ([1833f50](https://github.com/laft-linux/stav/commit/1833f5098f22887dccb93a092b3b3b89e5abe9c8))
- *(parser)* Add field punning to struct literals - ([391501e](https://github.com/laft-linux/stav/commit/391501e7b0b98e90d4bba986897fe05891ad9757))
- *(parser)* Infer lambda parameter types - ([3fc696f](https://github.com/laft-linux/stav/commit/3fc696f715634b360c9fb9ec95296b46bd92f851))
- *(stav)* Implement Error for Diagnostics - ([40b6fd8](https://github.com/laft-linux/stav/commit/40b6fd821e9c7d0a9aa15b348ebef158fe804bc2))
- *(stav)* Classify every token of a checked file - ([dbf9828](https://github.com/laft-linux/stav/commit/dbf982891e59852b5f31f8924709f52d7f006d74))
- *(stav)* Complete names, fields and variants at a position - ([e51104f](https://github.com/laft-linux/stav/commit/e51104fbf126184e8dab90b55bba1094e26b4ff4))
- *(stav)* Describe a declaration at its own name - ([294c679](https://github.com/laft-linux/stav/commit/294c679d1dbf927771a0ba402e9e6695fb835a83))
- *(stav)* Keep the types of a program that does not parse - ([5d24c97](https://github.com/laft-linux/stav/commit/5d24c97e272b6e20b7d45b884eeb301a3e43ebb0))
- *(stav)* Describe what a node of a program stands for - ([545dbc0](https://github.com/laft-linux/stav/commit/545dbc0c83f578c3b772ca6d84114fdb842f46a7))
- *(stav)* Analyze a program that has errors - ([ac01d1b](https://github.com/laft-linux/stav/commit/ac01d1b97e0dae64d54ac61cae7e8c32ade53a50))
- Feat: check files against host interfaces
 Host::interface writes what a host provides as one Stav file, and Host::from_interface reads it back. stav check and stav lsp find it
through a #! host directive or stav.host, by name, path or URL.

Dependencies: blake3, ureq and rustix are existing workspace
dependencies; no new crates. - ([55bed7a](https://github.com/laft-linux/stav/commit/55bed7ab9e07b07c96bbd094343e664832cfafb3))
- Add the parseJson, parseToml and toJson builtins - ([f93a0b4](https://github.com/laft-linux/stav/commit/f93a0b4fbb558e7958f0491177f8816a85f1f78e))
- Drive a program through its HTTP replies - ([5bd72de](https://github.com/laft-linux/stav/commit/5bd72dea03591bfe12cd1926584acb7cb9dc2a6b))
- Add the standard host modules crate - ([9ff919f](https://github.com/laft-linux/stav/commit/9ff919ff28aa592fe137d911fc7485343611b471))
- Declare a dependency by the path of a local package - ([4c05d5e](https://github.com/laft-linux/stav/commit/4c05d5e4921d5afb12bcbc99667b87787da72989))
- Find the package root of a downloaded archive - ([b3d81b6](https://github.com/laft-linux/stav/commit/b3d81b64101d44cc5e1e690b0c96bd1a7e3fae53))
- Import locked packages in the checker - ([7094260](https://github.com/laft-linux/stav/commit/7094260e546a6b05f9faec309b6d4c7903b7f38a))
- Fetch packages and write the lock - ([5269944](https://github.com/laft-linux/stav/commit/52699442ea8ab2c7baf8858af4cb810c3ad1291a))
- Check a package manifest - ([4ee783b](https://github.com/laft-linux/stav/commit/4ee783b06f0be16a3012229b628a691fa7f10f29))
- Add the Result type and try - ([128d49e](https://github.com/laft-linux/stav/commit/128d49e769e0ce99ca747d0cc888b4d353c90928))
- Add generic declarations and inference - ([8b9d647](https://github.com/laft-linux/stav/commit/8b9d64760d5450442bd3edeb915681b3ae774126))
- Name a top-level function as data - ([d2174c8](https://github.com/laft-linux/stav/commit/d2174c8e3f4fd81ddbd8bca2fa8916796daf754d))
- Copy a struct and replace some fields - ([31b5306](https://github.com/laft-linux/stav/commit/31b53063f2a50d3f00b45bb349efd7bb101cc4ca))
- Refuse a capability in a rendered value - ([9d26d93](https://github.com/laft-linux/stav/commit/9d26d93a306b5bf58f4729f74b3c382e9f859088))
- Let a program hold and call a host capability - ([27ad2a9](https://github.com/laft-linux/stav/commit/27ad2a9ef1460f2ce0348d2b1464ade15d4c8647))
- Allow recursive types under the script profile - ([716c923](https://github.com/laft-linux/stav/commit/716c92330c43448aa7637b1b1c9c6ff4c916b7da))
- Check a root under a chosen profile - ([15929d2](https://github.com/laft-linux/stav/commit/15929d238fee6b8a5d0e1f6abce90038af86b188))
- Call a function through a dynamic handle - ([6ae1177](https://github.com/laft-linux/stav/commit/6ae1177b4bc621958c4f557f9e5304a4d8f4aada))
- Record the calls and reads of an evaluation - ([83f2f43](https://github.com/laft-linux/stav/commit/83f2f4359ebbb34cbcdee4e189617d81e9b7c2d8))
- Make a prepared program shareable and thaw values lazily - ([15d05a0](https://github.com/laft-linux/stav/commit/15d05a0859d1afd2305b2dcdfd1d2184145cf0b1))
- [**breaking**] Bound evaluation depth and grow the stack - ([cf6faca](https://github.com/laft-linux/stav/commit/cf6faca50ad6c74a9b35e95dcd9e2a3b7a7e57b8))

  `Limits` gains `depth` (default 1000) and becomes
  `#[non_exhaustive]`, so a host builds it from `Limits::default`. Evaluation
  and value nesting stop with `E0617` at that bound instead of `E0611` and
  `E0612` at 384 and 128.

  stacker is crates.io only, MIT OR Apache-2.0, no git sources; psm needs
  Rust 1.88 within the workspace's 1.89.

- Stop a call with a deadline or a cancellation token - ([5785db8](https://github.com/laft-linux/stav/commit/5785db8faae852e4e77a0587e6aa7097fd7c6dc6))
- Feat: call a function of a prepared program
 RootSpec::library checks a program whose entries are modules and which has no value; Checked::eval refuses it with E0710. Checked::prepare evaluates every top-level binding once and freezes the values. Program::function checks an address and a nominal signature once, and Function::call converts the arguments, refines them, evaluates the function under the call's limits, and converts the result back; a value that does not fit the boundary is E0618. - ([bd09f8c](https://github.com/laft-linux/stav/commit/bd09f8cd0d9120e9cf5f4fadadd1246d0ecadbd1))
- Feat: key a host module's inputs by its version and signatures
 Checked::inputs composes a host module's entry from its version, the signatures of the functions the host registered for it, and its source, because a host can change the first two without touching the third. A type in a signature names the module that declares it, so two hosts that differ only in which module declares a type no longer share a key. - ([5bba478](https://github.com/laft-linux/stav/commit/5bba478f4b8b0650955a191ee5e4298e26d17e02))
- Feat: report a program that names a nondeterministic host function
 Checked::may_be_nondeterministic answers the static question of whether some file names a host function marked deterministic(false), which makes the inputs alone no cache key. A name in a definition the checker leaves unchecked does not count, because no evaluation runs it. The documentation of function and method now states the whole read-only rule. - ([f4e1b31](https://github.com/laft-linux/stav/commit/f4e1b31e670fa1686603bf2b02e3b5c4df4a6bd9))
- Type check and call host functions - ([6026bd9](https://github.com/laft-linux/stav/commit/6026bd9925846d9ec450f93e16618a3dca4ae585))
- [**breaking**] Add hashed raw strings, trimEnd and path constructor - ([7ced68b](https://github.com/laft-linux/stav/commit/7ced68bc8fff1c6aa9e3206ead046111a3a03a8c))

  `r#"..."#` is now a raw string. A program that wrote the identifier `r` directly followed by a comment that starts with a quote now writes a space between them.

- Add slices, captures, sortBy and indexed for - ([96a169d](https://github.com/laft-linux/stav/commit/96a169dc1503edfa30d7a1264c1f0d8938dc5110))
- Add the stav why command - ([4f6e550](https://github.com/laft-linux/stav/commit/4f6e5501f82f021db4adaf1bf724876d12c9dd51))
- Add field keys and hidden fields - ([6fd744b](https://github.com/laft-linux/stav/commit/6fd744be1234cd81e3a5dfb9a7d055ce7079fec2))
- Add check clauses to structs - ([7728629](https://github.com/laft-linux/stav/commit/77286296316e7c99ee5628e97b08fae2d9557054))
- [**breaking**] Add exact(e), absent and remove(x) - ([160382b](https://github.com/laft-linux/stav/commit/160382b9033069a0a98fb6d748b9993f26e957fd))

  `absent` is a keyword, like `none`. Stav 0.2.0 reads
  it as an identifier, so a file that uses `absent` as a name renames
  the name or quotes it.

- Leave opaque fields unchecked and evaluate selected attributes - ([9953149](https://github.com/laft-linux/stav/commit/9953149606f080543ed41ba5c6505de6f9621161))
- Drive a fetch exchange from a fixture in stav call - ([324efc0](https://github.com/laft-linux/stav/commit/324efc0de046a12986eb13cb40a236479ee9ca08))
- Add the HTTP module with its client and types - ([4f56c79](https://github.com/laft-linux/stav/commit/4f56c7974b9c40a01aa062c081486b98acc07334))
- Add the stav repl - ([32643f7](https://github.com/laft-linux/stav/commit/32643f7a716cbaed8430816438cd75db6c230deb))
- Download the packages of a fetch in parallel - ([2ed490a](https://github.com/laft-linux/stav/commit/2ed490aac1ebe5a40af45841ca43602e71e348dd))
- Call a function and print its result - ([2786056](https://github.com/laft-linux/stav/commit/278605693a31f2d85d4c7e87689d22e63762a5f3))

### 🐛 Bug Fixes

- *(check)* Find an opaque struct through an alias - ([020cd24](https://github.com/laft-linux/stav/commit/020cd24e5fa681967dd1b6908313dc2b8346642c))
- *(check)* [**breaking**] Refuse list and map literals of the wrong kind - ([354f046](https://github.com/laft-linux/stav/commit/354f0466e2bb70237093a2c4e30fb8663639b7fb))

  An empty [] or {} where the expected type is not a
  collection that literal can be, such as {} for a sum type or [] for an
  Int, no longer checks. Write a value of the expected type instead.

- *(check)* Report no unreachable arms after a refused binder - ([0fc2392](https://github.com/laft-linux/stav/commit/0fc23924236196ae2535438f75f243efe7f582cc))
- *(check)* [**breaking**] Refuse variants named after built-in types - ([a7c4959](https://github.com/laft-linux/stav/commit/a7c4959a592a8b065121956fdf6bda884d82afab))

  A sum variant named after a built-in type, such as
  the variants of type T = Int | Str, no longer checks. Rename the
  variant, for example to a payload variant | int(v: Int) | str(v: Str).

- *(check)* [**breaking**] Refuse match binders that look like variants - ([c948874](https://github.com/laft-linux/stav/commit/c948874c14d89a072173f166829fc2460a468b9f))

  A match binder close to a variant of the matched
  sum, such as debgu for debug, no longer checks. Write the variant you
  meant, or start the binder with _ when it should match every value.

- *(check)* [**breaking**] Reserve priority marker names - ([c6d4f12](https://github.com/laft-linux/stav/commit/c6d4f1222933f12fac9f36a66bddbeb3bece22c1))

  A top-level fn or a payload variant named default,
  force or exact no longer checks, also where it was reached as
  m.force(1) or P.force(x = 1). A bare call of such a name while a let,
  parameter or import of that name is in scope is now E0307 instead of
  calling the binding, so a = default(5) with
  let default = fn(x: Int) = x * 2, which gave 10, stops checking.
  Rename the declaration or the binding.

- *(check)* Reject ambiguous block names within structs - ([b102ef8](https://github.com/laft-linux/stav/commit/b102ef88884d1c150bcbe15850d0232876945128))
- *(eval)* Keep the order of the host in the note of E0619 - ([2bf71e0](https://github.com/laft-linux/stav/commit/2bf71e06829547cd2e6f62564f8f3fbdd5b01868))
- *(eval)* Settle deferred values before selecting a path - ([6a5722e](https://github.com/laft-linux/stav/commit/6a5722ef888bdb6fa29a1ca2af47b5f6edd8ab8c))
- *(eval)* Report E0619 for the outermost selected attribute - ([6f78d92](https://github.com/laft-linux/stav/commit/6f78d92231050db0ef59185379ceefcda8bd68b0))
- *(eval)* [**breaking**] Merge nullary tagged selections as scalars - ([3091075](https://github.com/laft-linux/stav/commit/309107556ce6a25587ae8155b5cbdacc9dd5c12b))

  Reject equal-priority none and nullary selections.

- *(format)* Write an alias as type Name = Type - ([70aaea5](https://github.com/laft-linux/stav/commit/70aaea504965e096251689be9c8def1678a4565f))
- *(format)* Keep the leading bar of a sum with one variant - ([d815864](https://github.com/laft-linux/stav/commit/d81586464d58c9f7d193572a437a2cbd092256bc))
- *(lexer)* [**breaking**] Refuse decimal numbers with a leading zero - ([92a10e0](https://github.com/laft-linux/stav/commit/92a10e0ab20f9eb74c4e814733a8fb89b14dbf71))

  Literals such as 0755, 00 and 01.5, which were read
  as the decimal numbers 755, 0 and 1.5, no longer check. Write 0o755
  for an octal number, or remove the leading zero.

- *(lsp)* Resync frames, follow the lifecycle and watch files - ([9ac1e69](https://github.com/laft-linux/stav/commit/9ac1e69edb4f33fad0367184c7e333f573d60c03))
- *(merge)* [**breaking**] Check computed-entry instance defaults - ([a5ebd26](https://github.com/laft-linux/stav/commit/a5ebd2659fdce1b875119b62adcaca4dd568a42f))

  Computed-key default entries now reject cycles in omitted struct defaults before evaluating keys or whole values.

- *(merge)* [**breaking**] Align fallback validation and suspend defaults - ([e733343](https://github.com/laft-linux/stav/commit/e733343f38ead0247faec45127cbb43375b92e33))

  Computed-key defaults retain map-level dependency edges. Late whole structs retain their computed URLs, and supplied map entries no longer append declared list defaults. Higher whole map keys replace lower nested maps, and higher whole options replace lower fields before defaults fill gaps.

- *(merge)* Merge deferred nullary sums as scalars - ([457e1b3](https://github.com/laft-linux/stav/commit/457e1b3a296c0f420eb5cfa54dfec26270e7caf3))
- *(merge)* [**breaking**] Preserve whole-value replacement boundaries - ([46e2f8a](https://github.com/laft-linux/stav/commit/46e2f8a671cba9bd1beffc0ab80cf819461c9129))

  Reject created options missing required replaced fields.

- *(merge)* [**breaking**] Resolve recursive late whole-value fallbacks - ([0955fb6](https://github.com/laft-linux/stav/commit/0955fb69efd9c0c0faddf497cae44e2239f5caba))

  Evaluate late sums beside higher tagged selections.
  Reject cycles in potential fallback defaults.

- *(merge)* [**breaking**] Validate late whole sums before evaluation - ([4d78c38](https://github.com/laft-linux/stav/commit/4d78c389f049ad175c50b1257fe4cc07b27db358))

  Reject equal or lower priority contributions to
  late whole sums with E0504.

- *(merge)* [**breaking**] Enforce static late whole-value priorities - ([3ea2cfb](https://github.com/laft-linux/stav/commit/3ea2cfbb35d7a53fdda01663deac57c1c9eda7a4))

  Reject self in map keys (E0606), equal or lower
  priority competitors of late whole values (E0504), ambiguous block
  names (E0443, formerly E0306), and duplicate interpolated keys
  (E0605). Invalid block field types now report E0447, not E0443.

- *(merge)* Evaluate only winning late literal children - ([098fabc](https://github.com/laft-linux/stav/commit/098fabcd49430926fba0cbeaa17b020b843af56e))
- *(merge)* Keep contribution paths independent of self - ([f1cb8bb](https://github.com/laft-linux/stav/commit/f1cb8bbcfd7a98daebe41e8f74c62890201aefde))
- *(render)* [**breaking**] Render paths relative to their import root - ([09dae84](https://github.com/laft-linux/stav/commit/09dae84a823c167542188c044aa93a75bd3eafc8))

  Every rendered Path changes text, for example from
  dir/files/x.conf to ./files/x.conf, so hashes of rendered values that
  hold paths change once. Value::Path(PathBuf) is now Value::Path { root, rel }. Code that matched on it reads the import
  root's directory from root and the relative path from rel, or joins
  them.

- *(self)* Make body cycle diagnostics provisional - ([f6cb986](https://github.com/laft-linux/stav/commit/f6cb986aa370ac603fe462798f1129d7998d6cc5))
- *(stav)* Read locks safely and expose package directories - ([d5425a7](https://github.com/laft-linux/stav/commit/d5425a7a09c1c21254203ce15d4cfc16bb7bf35e))
- *(stav)* Complete self, binders, types and variants as checked - ([6deb89b](https://github.com/laft-linux/stav/commit/6deb89b587d840113ec2d14ac2c84b0f1380b6ee))
- *(stav)* Describe nothing inside text the parser skipped - ([49be8b7](https://github.com/laft-linux/stav/commit/49be8b73a06882421f7ef9da7dad46bcc9468680))
- *(stav)* Highlight sum-keyed block labels and host types - ([6d20a1b](https://github.com/laft-linux/stav/commit/6d20a1bb032bbb0edb500895eda02aef944a9100))
- Match the application when checking against interfaces - ([9f0d2f3](https://github.com/laft-linux/stav/commit/9f0d2f3cdce8050de7e014cfb50d53fefa629914))
- Name a package manifest by its path in fetch errors - ([fefeba9](https://github.com/laft-linux/stav/commit/fefeba93b245ad507b328fe0c989d2d7c2b6a88f))
- Refuse an archive whose root holds no manifest - ([30eab2c](https://github.com/laft-linux/stav/commit/30eab2c2a957f0aa962f92c6b11ba394fb434411))
- Refuse a malformed lock and name a broken cached package - ([5a47a40](https://github.com/laft-linux/stav/commit/5a47a40419081fcfc59e352d0ba49a62bc5d0d8c))
- Finish the capability rules and their tests - ([627b2bc](https://github.com/laft-linux/stav/commit/627b2bc3f1e998a3dc9fd3fe488dd25507a90916))
- Point the recursive type error at its unguarded field - ([0200302](https://github.com/laft-linux/stav/commit/0200302f493d78158210e2242c00a9bdda1d36a6))
- Name the recursive type without a value - ([466de5f](https://github.com/laft-linux/stav/commit/466de5f806b9a0d8da0ccf8520aff5dda10c5e2b))
- Seal the dynamic parameter and its depth rule - ([f431a9f](https://github.com/laft-linux/stav/commit/f431a9f4538a5a6c1d7e89355e2f3e5341b2a9bc))
- Return the evaluated value from a dynamic call - ([b5bef79](https://github.com/laft-linux/stav/commit/b5bef790e5c41ec5edd770b231c7f15a281eb16f))
- Check the token after every host return and pin it with a test - ([14032ad](https://github.com/laft-linux/stav/commit/14032ad9777391b1ec861a8569a849064822842a))
- Check a hosted file under its repository root - ([1ed9dc3](https://github.com/laft-linux/stav/commit/1ed9dc336edfed6c1e1a09de3b2532fdfacb169e))

### 🚜 Refactor

- *(caps)* Move the disk loader into stav-caps - ([02ad832](https://github.com/laft-linux/stav/commit/02ad83279c458c18fc4234bf861bc815598b88ae))
- Settle the review notes on the lock and the fetch - ([8da94eb](https://github.com/laft-linux/stav/commit/8da94eb5c5dab23cd93f1ce6e9c87a812869c21e))
- Share the lock format between fetch and check - ([500cb1c](https://github.com/laft-linux/stav/commit/500cb1ceb60fc125caef052db91ee797f71638b2))

### 📚 Documentation

- *(api)* Give RootSpec::new an example and name definitions - ([8e78c83](https://github.com/laft-linux/stav/commit/8e78c8346858ad3a1792845cd69a6f9fa87593b9))
- *(check)* Restore the doc comment of finish - ([8de3c44](https://github.com/laft-linux/stav/commit/8de3c44bb76dbd668769e384a0a353a485c19dbc))
- *(merge)* Clarify placeholder checks and default eligibility - ([9bb156b](https://github.com/laft-linux/stav/commit/9bb156b758b4377a5f4b30f6f32ba73c197c1149))
- Qualify totality and determinism, name no version - ([dd4caa0](https://github.com/laft-linux/stav/commit/dd4caa0475bee457124667f73fc0ccf87db0eb73))
- Remove a duplicated paragraph from E0614 - ([bdbb59e](https://github.com/laft-linux/stav/commit/bdbb59e9e5ce004215bb5877bba09b22fb6039cd))
- Show a host that reads a directory and drives an exchange - ([31bfa54](https://github.com/laft-linux/stav/commit/31bfa5423e104748ccdab757a6cfb7d6a44271e2))
- Rewrite the README and crate docs for a first release - ([3dae2ef](https://github.com/laft-linux/stav/commit/3dae2efd7554fd250b43b045e49e5997acaabd72))

### ⚡ Performance

- *(merge)* Memoize optional fallback creator checks - ([f70e685](https://github.com/laft-linux/stav/commit/f70e685d7af4577a0c426598957bcafa29cd1ca7))
- *(stav)* Check and render many errors in linear time - ([ab5186d](https://github.com/laft-linux/stav/commit/ab5186d1050bc3d639429c053f76912aac1ef67a))

### 🎨 Styling

- *(merge)* Keep computed literal filtering formattable - ([0222e4e](https://github.com/laft-linux/stav/commit/0222e4e4975d2e58f90e7b7a123048193013b978))

### 🧪 Testing

- *(check)* Cover module lets and uppercase names - ([1005701](https://github.com/laft-linux/stav/commit/1005701bf73d1cd585fcca3e00b1f54ee84b04ac))
- *(eval)* Cover deleted entries and removals in why - ([ba1d2ea](https://github.com/laft-linux/stav/commit/ba1d2ea233f20f4fa707c04f47bf0d66d8101ec7))
- *(eval)* Cover which struct fields count as explicit - ([2aee044](https://github.com/laft-linux/stav/commit/2aee04455a19e9616bbbc857c572aae31590a87b))
- *(eval)* Cover the remaining language examples - ([e27b393](https://github.com/laft-linux/stav/commit/e27b3939ff85ede3bb8752377d9be25317ee7e1d))
- *(eval)* Cover eager constructor payload defaults - ([a4fb8c4](https://github.com/laft-linux/stav/commit/a4fb8c4555f0725a0f9307670b71525c9e6d0223))
- *(merge)* Cover static eligibility of constructor defaults - ([205c214](https://github.com/laft-linux/stav/commit/205c214b4b827694cd48c5da0db013c5d9c84ffa))
- *(merge)* Cover declared ancestor and computed key rules - ([15a656a](https://github.com/laft-linux/stav/commit/15a656a1cc42515eeaa8004f05adf79251aae40f))
- *(merge)* Cover supplied defaults and optional winners - ([aab4d6a](https://github.com/laft-linux/stav/commit/aab4d6aa2766bebd64144921d6c403989d460ab4))
- *(stav)* Assert the recipe budget in the recipes example - ([3e2a40d](https://github.com/laft-linux/stav/commit/3e2a40dc9653fcbd58415c4bd2423023e5af7f14))
- Cover packages end to end and document them - ([a4e9cb2](https://github.com/laft-linux/stav/commit/a4e9cb261a2d9d77504f6f2a421d145bd6736fdb))
- Show evaluation reads no input without capabilities - ([18d1531](https://github.com/laft-linux/stav/commit/18d15316eafae09e341bd872ba942e73b96dba07))
- Run the evaluation fixtures under both profiles - ([451339a](https://github.com/laft-linux/stav/commit/451339ac895e367674c3c60217467c7adfae1cd0))
- Cover the call acceptance tests and benchmark a call - ([3981921](https://github.com/laft-linux/stav/commit/3981921dbc34cb2eed781ba10e7e60a62a615f0a))
- Run the root path selection over every fixture - ([53f6ae0](https://github.com/laft-linux/stav/commit/53f6ae0311a0d53b304acea8cd1d983c0b77617c))
- Run the aliased variant arm and explain the clock - ([0d084db](https://github.com/laft-linux/stav/commit/0d084db41a8c9b9943a59af66830561377e089f2))
- Kill the fetch test child while it still unpacks - ([e1bb639](https://github.com/laft-linux/stav/commit/e1bb639eecccaaed887aaf49b045e3b7136086c8))
- Cover the call command's failure paths - ([7696e93](https://github.com/laft-linux/stav/commit/7696e93138f674bfe1b378c2cb09ba9675482105))

### ⚙️ Miscellaneous Tasks

- Bootstrap cargo workspace - ([eac7a9d](https://github.com/laft-linux/stav/commit/eac7a9d1cf0c368415862b53493e55fa455084ea))
- Keep a single changelog for the workspace - ([4e3d6ca](https://github.com/laft-linux/stav/commit/4e3d6ca619c0a4376286bd182cf124954c2be11f))

## [0.2.0](https://github.com/QaidVoid/stav/compare/v0.1.0...v0.2.0) - 2026-10-29

### ⛰️  Features

- *(check)* Resolve symbols and references past unfit bindings - ([f581799](https://github.com/QaidVoid/stav/commit/f5817994ef83647e50f0a0cfe28a938adf157cf5))
- *(eval)* Point spans inside variant payloads - ([bdfe2ca](https://github.com/QaidVoid/stav/commit/bdfe2caf39f8f6fce96c5dc7701228e243e4b0aa))
- *(eval)* Fill declared defaults in host struct values - ([28ff2c0](https://github.com/QaidVoid/stav/commit/28ff2c04e390694bb2ddd6946f8ee94c7207e7d8))
- *(eval)* Supply host module values at evaluation time - ([6c157cc](https://github.com/QaidVoid/stav/commit/6c157cce009be288d7cca139ccd5572f480f60b3))
- *(eval)* Report the winning priority of an attribute - ([59d0229](https://github.com/QaidVoid/stav/commit/59d0229a336ef8ad6d257febb699253a1de11084))
- *(eval)* Return the path of every symbol occurrence - ([ada2561](https://github.com/QaidVoid/stav/commit/ada25611eb1bc5e3f6d5547b267dabeb7de830e4))
- *(eval)* Point spans at list elements and literal entries - ([19ce480](https://github.com/QaidVoid/stav/commit/19ce480eb41a02268b796075a034f5503611ed48))
- *(eval)* [**breaking**] Merge each part once into a block - ([b34ea21](https://github.com/QaidVoid/stav/commit/b34ea21f5777b0a6ac9be655310abf1ea5192f38))
- Let hosts build and replace diagnostics - ([e95e64b](https://github.com/QaidVoid/stav/commit/e95e64b82ab5b0e19ba50005519cd087accc630a))

### 🐛 Bug Fixes

- *(check)* Report a let used too early instead of a symbol - ([ae015f9](https://github.com/QaidVoid/stav/commit/ae015f9bd5acbe833836b3bb68f35ac087a6eb17))

### 🚜 Refactor

- *(eval)* Share the evaluation of list literal elements - ([3ef01ef](https://github.com/QaidVoid/stav/commit/3ef01ef9a275e59350e54b42702afbd8cf2dff5f))

### 📚 Documentation

- *(eval)* State how host values, priorities and keys behave - ([5a14905](https://github.com/QaidVoid/stav/commit/5a149054f10cbd40a606803a75575a0ec9b68259))

### 🧪 Testing

- Replace real program names in new fixtures and docs - ([685e91c](https://github.com/QaidVoid/stav/commit/685e91cb61f32011b2aa9d685a3ca8cae335e6b0))

## [0.1.0] - 2026-10-29

### ⛰️  Features

- *(ast)* Add a typed view of the syntax tree - ([a146b69](https://github.com/QaidVoid/stav/commit/a146b69ae2702cbef0abdb94cdbc4f6daceac062))
- *(check)* List source inputs with BLAKE3 hashes - ([0b100c0](https://github.com/QaidVoid/stav/commit/0b100c0a0ee5a0ea2d783701f68c17d2b8e3f175))
- *(check)* Reject recursion and self dependency cycles - ([18cba76](https://github.com/QaidVoid/stav/commit/18cba76089997346cfd04d45221f4a9236fdec14))
- *(check)* Type check declarations, expressions and bodies - ([8ff59a6](https://github.com/QaidVoid/stav/commit/8ff59a6e950cdee70464bcaab0f2c152823f0d35))
- *(check)* Load roots, imports and part files through a loader - ([6dac29b](https://github.com/QaidVoid/stav/commit/6dac29b6c797e48a832c5a56db416fecd13b744a))
- *(cli)* Add the stav command with fmt, check and eval - ([16ccde1](https://github.com/QaidVoid/stav/commit/16ccde1385ece022bce44b22ec3e716003bcf79f))
- *(eval)* Render the attribute at a path - ([0d6fef7](https://github.com/QaidVoid/stav/commit/0d6fef7f3f053d58a62fd8074ba584efe9326d56))
- *(eval)* Evaluate checked programs into merged values - ([eb9a315](https://github.com/QaidVoid/stav/commit/eb9a315e3ffc8caa788c75a203bee578ad058b76))
- *(format)* Format source text into its canonical layout - ([9bc2190](https://github.com/QaidVoid/stav/commit/9bc21904080ae679da0e7f89039d409b739bdf80))
- *(lexer)* Lex strings with interpolation and indentation - ([070cf75](https://github.com/QaidVoid/stav/commit/070cf75a3f4c4cb8d5efa3873bf6f40b995007a5))
- *(lexer)* Lex identifiers, symbol words, numbers and punctuation - ([a764cdd](https://github.com/QaidVoid/stav/commit/a764cdd45cdf616a4e2a0a518b003ac8c0bc3ed8))
- *(parser)* Parse source into a lossless syntax tree - ([887d042](https://github.com/QaidVoid/stav/commit/887d04289f78b0b8de6fdae2e09f33eaf555afd3))
- *(value)* Convert values to Rust types through serde - ([4fc66df](https://github.com/QaidVoid/stav/commit/4fc66dfa29a247caec9fbb2d5af7f4314f8785e2))
- *(value)* Add values with JSON, TOML and YAML rendering - ([c9c24e3](https://github.com/QaidVoid/stav/commit/c9c24e37106e8d76cd93914168b9f0c5af1b81d1))
- Expose the source size limit and apply it in fmt - ([03d7217](https://github.com/QaidVoid/stav/commit/03d721754fb1d550b23af04e26730d6ec6c4aadf))
- Parse attribute paths in the form they display in - ([a8ccbc1](https://github.com/QaidVoid/stav/commit/a8ccbc1078f0691d5ab63ce9160b9ad3b514bf1b))

### 🐛 Bug Fixes

- *(check)* Refuse entries outside their root or listed twice - ([23e837a](https://github.com/QaidVoid/stav/commit/23e837ad3d0b330943011a587500cf8023d51bd9))
- *(check)* Report repeated includes, arity and markers once each - ([b2ca0c3](https://github.com/QaidVoid/stav/commit/b2ca0c34eb34456f9e2a805c25323bfad01d446b))
- *(check)* Resolve let bindings, map keys and set comprehensions - ([b4f4627](https://github.com/QaidVoid/stav/commit/b4f46273b8ab2faf084121c8a1c596ae700e1751))
- *(check)* Keep invalid literal patterns from covering other arms - ([357a1ff](https://github.com/QaidVoid/stav/commit/357a1ffe5e8c258c8303dc12fb889855bd210294))
- *(check)* Find cycles through omitted defaults - ([74f6efd](https://github.com/QaidVoid/stav/commit/74f6efdb429570370b347e679cd5c1ae32fc0fdb))
- *(check)* Resolve refinements of types written in bodies - ([9993a11](https://github.com/QaidVoid/stav/commit/9993a11fa0a2b318783170fd1ff6b4f32d49c933))
- *(check)* Check long chains of files without recursing - ([f9c979d](https://github.com/QaidVoid/stav/commit/f9c979d1c650273aec7bb6e3296d85e1ecb3c4e4))
- *(cli)* Skip hidden entries when fmt walks a directory - ([bc7b524](https://github.com/QaidVoid/stav/commit/bc7b5246e87e31b03ca688521a70ab777bf9b7ef))
- *(cli)* Resolve --root-dir before locating the entry - ([96a5686](https://github.com/QaidVoid/stav/commit/96a5686fb7961fbf62616cdf8eac0b665e3cf5e4))
- *(eval)* Name the whole path of a broken reference - ([d0ed3fb](https://github.com/QaidVoid/stav/commit/d0ed3fbb342b4d2d58950a229b66637a197aab58))
- *(eval)* Keep map keys and local lookups linear and counted - ([309b1e1](https://github.com/QaidVoid/stav/commit/309b1e1c0567702c39998ae66efe805ae11405dd))
- *(eval)* Enforce refinements of struct fields and results - ([9cb6be2](https://github.com/QaidVoid/stav/commit/9cb6be294cdec62afc2ee52484f75b4b9ddb122d))
- *(format)* Keep blank lines between let bindings - ([6c832c8](https://github.com/QaidVoid/stav/commit/6c832c8a3a7f937982a0616b1e5d1f9d0130005b))
- *(format)* Keep comments before braces and bodies in place - ([5b68f0a](https://github.com/QaidVoid/stav/commit/5b68f0adabee04e5fd6ca89145b6b4d2b9a6fbed))
- *(lexer)* Explain a multi-line string in a single-line one - ([dda12ec](https://github.com/QaidVoid/stav/commit/dda12ec37b137b793190ba1e69dc224c8ad56fab))
- *(lexer)* End nested multi-line strings at single-line line feeds - ([25fb3fe](https://github.com/QaidVoid/stav/commit/25fb3fe4401809012804cd7241bdd4bea1212567))
- *(lexer)* Sharpen lexical diagnostics and token docs - ([17b3b47](https://github.com/QaidVoid/stav/commit/17b3b47cb42b1e05c5f7d6935dd5d639e1d25113))
- *(lexer)* End path literals at commas and equals signs - ([2cdc194](https://github.com/QaidVoid/stav/commit/2cdc19448d7a37b4f74920c8adb6c36d8e8dfe84))
- *(lexer)* Allow digit separators only between two digits - ([475932a](https://github.com/QaidVoid/stav/commit/475932ab88d0589ead167370c5dfbea68013b9e6))
- *(lexer)* End single-line strings at the line end through nesting - ([9fa40a3](https://github.com/QaidVoid/stav/commit/9fa40a3f5d1dfb4031e27f765c37127086c566a5))
- *(lexer)* Strip multi-line indentation in linear time - ([ad73cda](https://github.com/QaidVoid/stav/commit/ad73cda5b85b538bb4f8aad6419b47216155db14))
- *(parser)* Report a symbol word import alias with E0206 - ([0b08461](https://github.com/QaidVoid/stav/commit/0b08461732d5d144d9458f64d2e95a6e57c07200))
- *(parser)* Report misplaced arguments once per list - ([6679d56](https://github.com/QaidVoid/stav/commit/6679d568c71a640fa801952621c7e5dce6e6e5b7))
- *(parser)* Report stray commas between elements - ([80e98aa](https://github.com/QaidVoid/stav/commit/80e98aac7ad616fea23f9b6646957c1fd5943fc5))
- Give each item placement rule its own error code - ([fd80093](https://github.com/QaidVoid/stav/commit/fd80093aa083b92fe7c0ac26526a4a93abbce67c))

### 🚜 Refactor

- *(check)* Drop dead fact fields and document declarations - ([1fb1e5d](https://github.com/QaidVoid/stav/commit/1fb1e5d53af8e9d94910de4900dc6ffa3bfb41f8))
- *(check)* Return input sources instead of hashes - ([4369438](https://github.com/QaidVoid/stav/commit/4369438658215b952c848471cc6ae80099bcbae4))
- *(format)* Drop an unreachable arm and fix a doc comment - ([f8fa017](https://github.com/QaidVoid/stav/commit/f8fa017087361fbd6326988cf5ef2fef48f451c2))
- *(syntax)* Keep the root index in the tree - ([99f48f4](https://github.com/QaidVoid/stav/commit/99f48f43dfca271e28369255044e6f521d6c405d))

### 📚 Documentation

- *(cli)* Show the default fuel and a neutral path example - ([920689a](https://github.com/QaidVoid/stav/commit/920689a8b5ade609d6f1314559886871e92593c1))
- Rewrite the README and crate docs for a first release - ([3dae2ef](https://github.com/QaidVoid/stav/commit/3dae2efd7554fd250b43b045e49e5997acaabd72))
- Use invented names in doc examples - ([caac08b](https://github.com/QaidVoid/stav/commit/caac08b71db050d1257fdc8e8daa350cd62cbbc4))

### ⚡ Performance

- *(check)* Reuse one parent array when finding cycles - ([066ba55](https://github.com/QaidVoid/stav/commit/066ba558fd87c851d362d9b8a5f2de5b0013828a))
- *(check)* Index the exhaustiveness matrix by its first column - ([66d6bbf](https://github.com/QaidVoid/stav/commit/66d6bbf67046bb1217a693f5b1686ca99311a1b6))

### 🧪 Testing

- *(check)* Use neutral names in suggestion and property tests - ([8d03d8a](https://github.com/QaidVoid/stav/commit/8d03d8a68dd9a0b77973d21cee6b8e883dc6cc06))
- *(check)* Add property tests and a checker fuzz target - ([f60457b](https://github.com/QaidVoid/stav/commit/f60457b1361b76ce429d1c040ac4b76b43bc7499))
- *(cli)* Cover warnings and use neutral fixture names - ([e1c5558](https://github.com/QaidVoid/stav/commit/e1c5558520db3753f705e0b8d15dbae85c499662))
- *(eval)* Pin refinements of defaulted payload fields - ([0257f19](https://github.com/QaidVoid/stav/commit/0257f192e5d9bb8e325571162fc4ac500f62baff))
- *(eval)* Add a benchmark of 2 000 generated recipes - ([c4bfc80](https://github.com/QaidVoid/stav/commit/c4bfc801820665dc399cf3f95ef5874babe17345))
- *(eval)* Cover evaluation with fixtures and property tests - ([ee0f6fc](https://github.com/QaidVoid/stav/commit/ee0f6fc5c230baa59b6c32a48de0354f1a5c98d5))
- *(format)* Share one meaning helper between formatter tests - ([c65e069](https://github.com/QaidVoid/stav/commit/c65e0690fd6463b1ec67e19bad7f580e6ff28c83))
- *(format)* Cover the printer with small documents - ([c525d70](https://github.com/QaidVoid/stav/commit/c525d708834c5932ddf2960532b90992915008b5))
- *(lexer)* Check values of nested multi-line strings - ([5240e98](https://github.com/QaidVoid/stav/commit/5240e98df8b9fa2926ed506f7ecad1bea23dd323))
- *(lexer)* Cover indentation of nested multi-line strings - ([e5c3825](https://github.com/QaidVoid/stav/commit/e5c3825aea9404b6a8a02cf14890810e7258745e))
- *(lexer)* Print token kinds last in snapshots - ([80081ae](https://github.com/QaidVoid/stav/commit/80081ae03a01b602744094064de00429d460ea3a))
- *(parser)* Check exact node spans and child order - ([ce20473](https://github.com/QaidVoid/stav/commit/ce20473689de799767be56ce2913edc4cca71485))
- Replace real program names in fixtures and tests - ([521ac32](https://github.com/QaidVoid/stav/commit/521ac327d080af5fc204318a2fd3653c038e14a5))

### ⚙️ Miscellaneous Tasks

- Add crates.io metadata and keep the binary out of docs - ([cddc4cf](https://github.com/QaidVoid/stav/commit/cddc4cfe9ab3b584cc1149dc45c341a4e5b87662))
- Bootstrap cargo workspace - ([eac7a9d](https://github.com/QaidVoid/stav/commit/eac7a9d1cf0c368415862b53493e55fa455084ea))

### Build

- Declare dependencies once in the workspace - ([9b52ecc](https://github.com/QaidVoid/stav/commit/9b52ecc56e418932479fa47828ce88c8b168b456))
