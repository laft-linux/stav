
## [0.8.0](https://github.com/laft-linux/stav/compare/v0.7.0...v0.8.0) - 2026-12-30

### ⛰️  Features

- *(caps)* Report the paths that a check looks at - ([355aefa](https://github.com/laft-linux/stav/commit/355aefa99c88dc4f4f5b767379a4aed043ab7d84))
- *(schema)* [**breaking**] Show the default of a field and allow later fields - ([e79eb5a](https://github.com/laft-linux/stav/commit/e79eb5a3c773cac02a0aac5b881f5c086eabc129))

  `SchemaIndex`, `SchemaStruct`, `SchemaField`, `SchemaSum`, `SchemaVariant` and `Description` are now `#[non_exhaustive]`. A host reads them as before, but cannot build one, and a pattern on one needs `..`.

- List the functions of a program that a host can call - ([2c3c901](https://github.com/laft-linux/stav/commit/2c3c90110ab511c9e965b798e988ddcae2f25bad))
- Convert Rust values to Stav values through serde - ([da84484](https://github.com/laft-linux/stav/commit/da844845293e8a0d1def62e98296cc357a6bee91))
- Let `??` fall back for the err of a Result - ([9a51d51](https://github.com/laft-linux/stav/commit/9a51d51fce67bf9d3c6d429f6a7952cfe0083f10))
- Check and evaluate an expression in a program - ([1516d13](https://github.com/laft-linux/stav/commit/1516d13a5ba95a3fb65b5b81f6a6f70cefd11574))
- [**breaking**] Evaluate TOML documents against a schema - ([2d7586a](https://github.com/laft-linux/stav/commit/2d7586a0864f51a0df722096a25748958aea2ca8))

  The reasons that `parseToml`, `parseJson` and `fromData` give in an `err` have new texts. Those of `parseToml` start with the line and the column, and a misspelled name comes with a suggestion.


### 🐛 Bug Fixes

- Report an opaque field that a host call reads - ([c6adf15](https://github.com/laft-linux/stav/commit/c6adf1574dd17e18a942af43fa0a3c90b6f845d8))
- Report a literal where a function is needed - ([95d1aff](https://github.com/laft-linux/stav/commit/95d1aff30c2dbf77b00934429cfbfaf766110cd3))

### 🚜 Refactor

- *(repl)* Evaluate expressions through the library - ([be92b6d](https://github.com/laft-linux/stav/commit/be92b6d3689c207b05d713b21070ca17f002db3c))
- Read TOML with one reader that knows places - ([0f17832](https://github.com/laft-linux/stav/commit/0f178322c8abd29a8c12194a678dff8a6c619086))

### 📚 Documentation

- Describe fallbacks for a Result - ([22cd03c](https://github.com/laft-linux/stav/commit/22cd03cfd1cb1d4f589f1112a5e879b64853e944))

## [0.7.0](https://github.com/laft-linux/stav/compare/v0.6.0...v0.7.0) - 2026-12-28

### ⛰️  Features

- Stop a check at a deadline or by a token - ([bf54f70](https://github.com/laft-linux/stav/commit/bf54f70a433d61c1cb5243cdc05f44ae2cd29200))
- [**breaking**] Stop an evaluation at a deadline or by a token - ([9a2ca31](https://github.com/laft-linux/stav/commit/9a2ca3137cdbed5405856e03468ef72079e6c119))

  `Checked::{eval, eval_with, eval_selected, validate,
  prepare}` take `CallOptions` or a reference to `Limits`. A call that
  passes `&limits` stays as it is. One that passes `&Default::default()`
  has to name the type, and a path to a method, such as `Checked::eval`,
  needs a closure where a function is expected.

- End a match of a regular expression at the deadline - ([e23564a](https://github.com/laft-linux/stav/commit/e23564af38ae309d772a2a5cf7556ee500d91fb6))
- [**breaking**] Charge regular expressions by their size and width - ([277e62a](https://github.com/laft-linux/stav/commit/277e62adf40354847125b50d14f786de45b2dbf4))

  A pattern costs more steps and bytes than its text, so
  a program can cross a limit it stayed under before. A pattern over
  128 KiB of text or a written size of 500000 is refused.

- Read data as a type with `fromData` - ([3d6ceac](https://github.com/laft-linux/stav/commit/3d6ceaca8130511e8fa96e15ac6650db0e28c10a))

### 🐛 Bug Fixes

- Name the evaluation when it is stopped, not a call - ([c18eec9](https://github.com/laft-linux/stav/commit/c18eec96af3285893a07528267f5a394ba00c6df))
- Validate a part whose definition reads an opaque field - ([16f428c](https://github.com/laft-linux/stav/commit/16f428c85c7cab3aa94469aab7f67e0e00576b8b))

### ⚡ Performance

- *(cli)* Lex a file once, and free nothing before the end - ([4bbfe8a](https://github.com/laft-linux/stav/commit/4bbfe8a15f71ea14b16262e4958555fb5db2a92e))
- *(cli)* Copy the text of a file less often - ([1562b40](https://github.com/laft-linux/stav/commit/1562b40a9b6aa5e86c2420a778167a40e7944bbc))
- Check the arguments of a call only when one does not convert - ([815108c](https://github.com/laft-linux/stav/commit/815108c9939e1a56f584b7ac5c276553cedeb218))
- Keep the code of small functions in less memory - ([02d0644](https://github.com/laft-linux/stav/commit/02d0644c12110dbab947cb8b089496dc75690059))
- Declare the names of a file in one table - ([d153d0d](https://github.com/laft-linux/stav/commit/d153d0d448bf3023d838ec3c6772403ed060090a))
- Reuse the list of arguments between calls - ([e918ae3](https://github.com/laft-linux/stav/commit/e918ae35974f910e1ed1925823fb6ef3414703ee))
- Leave out the origins when only the value is read - ([6ccbf00](https://github.com/laft-linux/stav/commit/6ccbf00333bb94b7d35a8e58873ce5a662834633))
- Set up less for each call of a function - ([f9633c0](https://github.com/laft-linux/stav/commit/f9633c038ca9bff646edf30ee9df3201042f3b89))
- [**breaking**] Read and check a file with less memory - ([23abecc](https://github.com/laft-linux/stav/commit/23abecc819e972962f83b8f09dd29d8e57116837))

  `MAX_SOURCE_LIMIT` is 1 GiB, 4 GiB before, so that every
  index into the syntax tree of a file fits 32 bits.

- Match patterns that read much text with an automaton - ([6fe7711](https://github.com/laft-linux/stav/commit/6fe7711d5b3412d62ffc64e69fe60bc033710b12))
- Keep literals whole in the merge - ([26edbed](https://github.com/laft-linux/stav/commit/26edbed39b99bea979cd2b678717497d348abc44))
- Open an imported file in one step - ([2743d26](https://github.com/laft-linux/stav/commit/2743d2624b730e6dfbba8113427a621b661012e2))
- Give the large lists their size at once - ([1fef8f2](https://github.com/laft-linux/stav/commit/1fef8f23552d71dc13d4e0425c4beddf65c1b4b5))
- Skip the passes of a merge that have nothing to do - ([fdde323](https://github.com/laft-linux/stav/commit/fdde32360a57b947d4aa7b115a8b16807d0e4ebe))
- [**breaking**] Resolve an imported file and its root in one step - ([ab6cabf](https://github.com/laft-linux/stav/commit/ab6cabfe85b32d929ab73c02c59ed98a8a5eab29))

  `packages::resolve_module_source` takes the resolved
  path, so that its caller can use it too.

- Copy no names to check the argument of a call - ([b9d5a53](https://github.com/laft-linux/stav/commit/b9d5a53865927a86992fbe633ba931eefefdbcbb))
- Allocate less for an attribute and for a call - ([bc1fb33](https://github.com/laft-linux/stav/commit/bc1fb331d9c477a7dcc19533a4a7232ab6dfbb6a))
- Do no work for the whole program in a call - ([11473a1](https://github.com/laft-linux/stav/commit/11473a1745b3709d7cf43ce5818f3631b4b25f0b))
- Look up a source file without listing directories - ([131d8ba](https://github.com/laft-linux/stav/commit/131d8babc35557375d570ae4878f82ca6310b05d))
- Copy fewer names and diagnostics in a check - ([b045afc](https://github.com/laft-linux/stav/commit/b045afc275910677f849a58cca74549c298cce7e))
- Hold the facts of a program in less memory - ([b0eb967](https://github.com/laft-linux/stav/commit/b0eb9677252b2c6e58d79601763a2fc9e7c2d03b))
- Do less for each file and each start of the command - ([54d52c9](https://github.com/laft-linux/stav/commit/54d52c94ec74abafff48018b6fdbdca66ff454f3))

### 🧪 Testing

- Keep a chain of links away from the limit of the system - ([8dc5061](https://github.com/laft-linux/stav/commit/8dc5061b631e33a426b6eb335eee0eaec97e2bd4))

## [0.6.0](https://github.com/laft-linux/stav/compare/v0.5.0...v0.6.0) - 2026-12-24

### ⛰️  Features

- *(check)* Infer types without refinements - ([9dcf21a](https://github.com/laft-linux/stav/commit/9dcf21a0d0226ba674c7fd7cf85132da76d558be))
- *(check)* Warn about a `let` that nothing reads - ([2b3c38b](https://github.com/laft-linux/stav/commit/2b3c38baa3f28773d8daca37b2d164601f633c71))
- *(check)* Warn about ${name} where the name is a binding - ([be944c1](https://github.com/laft-linux/stav/commit/be944c1f0ff6190c52b36c8779291de3e1d65191))
- *(check)* Say what to write for unsupported syntax - ([1527f61](https://github.com/laft-linux/stav/commit/1527f6183f271e2b00a25fe82b23244907d56427))
- *(check)* Let the host set the largest source file - ([7c7b66d](https://github.com/laft-linux/stav/commit/7c7b66ddf6545bf7deb9100ba3be5e43624beecf))
- *(cli)* [**breaking**] Read constructs of several lines in stav repl - ([e1dd636](https://github.com/laft-linux/stav/commit/e1dd636074338cd83d78914a162d4b6d825bfb9a))

  In piped input of `stav repl`, an incomplete line joins
  the next one, where it was an error.

- *(cli)* Evaluate again after a change with stav eval --watch - ([d460f53](https://github.com/laft-linux/stav/commit/d460f5313a551fc3e59b483433c3914617c804fc))
- *(cli)* Import YAML documents with stav import - ([410efb6](https://github.com/laft-linux/stav/commit/410efb6d708aaecd14cc2e11a6f002f7014fbb91))
- *(cli)* Import TOML documents with stav import - ([ff3c873](https://github.com/laft-linux/stav/commit/ff3c873914d753fdb9dac12e11e43686599db5bd))
- *(cli)* Add stav import for JSON - ([aceb304](https://github.com/laft-linux/stav/commit/aceb30465c85362d045b7ab50ec09682878ab87e))
- *(cli)* Repair line ends and byte order marks in `stav fmt` - ([c80f916](https://github.com/laft-linux/stav/commit/c80f916b1e5af47cee68265946952655829339a5))
- *(cli)* Write a first program with `stav init` - ([c1b682e](https://github.com/laft-linux/stav/commit/c1b682eec9159fd1509f58448775092771ad2a45))
- *(cli)* Set the largest source file of check and eval - ([e2ac8a8](https://github.com/laft-linux/stav/commit/e2ac8a8434ed3965024e11131895eeabc708b043))
- *(cli)* [**breaking**] Validate files that name a host interface - ([df7e7b8](https://github.com/laft-linux/stav/commit/df7e7b8ed39310d25481aaec66cedecf223346d9))

  Stav check of a file that names an interface may fail
  where it passed. Host::interface refuses a host whose interface could
  not be read back.

- *(cli)* Edit, recall and complete constructs in stav repl - ([7be6207](https://github.com/laft-linux/stav/commit/7be62072197ffc95e1068374c865b5abbf5f8561))
- *(cli)* Print the type of an expression in stav repl - ([2f4af2e](https://github.com/laft-linux/stav/commit/2f4af2e6c0fd8949da9689c9591e6453ce7f8d9f))
- *(cli)* Read JSON without losing keys or numbers - ([05f0988](https://github.com/laft-linux/stav/commit/05f0988f0a9699948375f065ee54882468d47c93))
- *(cli)* Show the first 20 errors of a run - ([06e5aa2](https://github.com/laft-linux/stav/commit/06e5aa2d60c112c90987d8140acc47d455416034))
- *(cli)* Set the largest source file of fmt - ([3478b8d](https://github.com/laft-linux/stav/commit/3478b8d5ba92209fc53f3a04f8550670a591a274))
- *(cli)* [**breaking**] Read a program from standard input - ([22d53a4](https://github.com/laft-linux/stav/commit/22d53a40e927f10dbcad806c4f282219b4110324))

  `stav check -` and `stav eval -` no longer read a file
  with the name `-`, which is now written `./-`.

- *(cli,lsp)* Name the host file stav.host.stav - ([22535ef](https://github.com/laft-linux/stav/commit/22535efe10f15e4e49494922d931354623102a26))
- *(eval)* Help with a list that a fold copies - ([04e17a2](https://github.com/laft-linux/stav/commit/04e17a22d44e46d41155c002daa26e6e46ec8510))
- *(eval)* Validate the known entries beside an unknown key - ([d087ec9](https://github.com/laft-linux/stav/commit/d087ec948c10c5bb39cca88ab96ff2a64160f394))
- *(eval)* Keep what a possible statement cannot change - ([1c39cca](https://github.com/laft-linux/stav/commit/1c39cca7836ead3a630cef8081b5b376f88dc48c))
- *(lsp)* Rename a declaration in every open program - ([72ece5c](https://github.com/laft-linux/stav/commit/72ece5c0c490b95f38f19d5e1db39c67eb6393be))
- *(lsp)* Show the signature of the call being written - ([36cc8a2](https://github.com/laft-linux/stav/commit/36cc8a226a11f8fe8120e1bc73095bcef98be3bf))
- *(lsp)* Find references - ([a2a98c2](https://github.com/laft-linux/stav/commit/a2a98c285c3fbe29b2166da7dc9dc1982b2df8a0))
- *(lsp)* Offer the fixes as code actions - ([870b910](https://github.com/laft-linux/stav/commit/870b910e27960acc369539a7994ac8378ec06be9))
- *(lsp)* Check against the unsaved text of an open interface - ([2c8b2f7](https://github.com/laft-linux/stav/commit/2c8b2f77d439aaca305b9e6783bd6b17ab888a47))
- *(lsp)* Send the document version with diagnostics - ([e40405a](https://github.com/laft-linux/stav/commit/e40405af3c02294ea12f23e9c7065e0503629ab1))
- *(packages)* Let a package name the oldest Stav it works with - ([ebd6cad](https://github.com/laft-linux/stav/commit/ebd6cad46c935a3ad299d7a04306433ded25a5ff))
- Feat(check): give diagnostics fixes that are known to work
 `Checked::fixes` returns the edits that remove a diagnostic, for a name
with one close candidate, a help that says all of what to write and a
binding that nothing reads. Each one is checked before it is returned.
`stav check` writes them as `fixes` in its JSON diagnostics. - ([f9921e5](https://github.com/laft-linux/stav/commit/f9921e556e89baeb01ef0be9b81ba8be0a6c962c))
- Feat(eval): read data documents straight into Rust types
 Checked::data_reader prepares a schema, and DataReader::read reads the
documents that render_stav writes without a check and an evaluation.
Lenient keeps a refused map entry without failing the whole document. - ([0f53736](https://github.com/laft-linux/stav/commit/0f537366aa610602fe503b00996805da027ace50))
- Feat(eval): validate programs with unknown host values
 Checked::validate evaluates a program without its application and
reports an error only when every evaluation of it would fail. A new
fuzz target compares it with evaluations under several hosts. - ([0f8e823](https://github.com/laft-linux/stav/commit/0f8e8230d613d260894b64aefc620b161fbb2d22))

### 🐛 Bug Fixes

- *(call)* Find functions that take maps with refined keys - ([cfe4d2b](https://github.com/laft-linux/stav/commit/cfe4d2b637ea464207bc6a54f8102fe1f54c07bd))
- *(check)* Grow the stack for nested expressions - ([6559550](https://github.com/laft-linux/stav/commit/6559550948a0f144765d39a514b4095bac4acbde))
- *(check)* Show a type in a message up to a bounded length - ([be9c444](https://github.com/laft-linux/stav/commit/be9c4442c6e77a37572a6560f7f46ca539d89f01))
- *(check)* Walk the types of a call once for each caller - ([3c6624f](https://github.com/laft-linux/stav/commit/3c6624f14774c2e38fd087651b0814e36ace4117))
- *(check)* Spell out the name of a type when it is read - ([2bc0bdc](https://github.com/laft-linux/stav/commit/2bc0bdc06572493102bee114fcb515c4e0afeb1e))
- *(check)* Visit a part that a type repeats once - ([5f44d9e](https://github.com/laft-linux/stav/commit/5f44d9e7e1d77a5a1f788f85af89bfffbbf530a1))
- *(check)* Follow a chain of declarations once - ([267c0f1](https://github.com/laft-linux/stav/commit/267c0f136d8393b9d478b071e8d90dc4b19ec47c))
- *(check)* Report a message once for a file with two roles - ([81c1efe](https://github.com/laft-linux/stav/commit/81c1efe98f8ed7d1e767a01c67dafce64a18fe64))
- *(cli)* Say that an old archive has a renamed manifest - ([db59381](https://github.com/laft-linux/stav/commit/db59381381a29a0383374e5525b04394289a2244))
- *(cli)* Take late imports and long constructs in stav repl - ([53d5813](https://github.com/laft-linux/stav/commit/53d58138be19b9154de156763ab09aa4e45fff9c))
- *(cli)* Show what was typed in the errors of stav repl - ([95919c4](https://github.com/laft-linux/stav/commit/95919c4ca81feb069fee84f5b2fd5efb21ddbf1d))
- *(cli)* Cut a long line around the spans of an error - ([09bdc93](https://github.com/laft-linux/stav/commit/09bdc935a087705b5f8662b4763d62cba1474d9d))
- *(cli)* Build stav repl with Rust 1.89 - ([6987b0a](https://github.com/laft-linux/stav/commit/6987b0acb99e9635a6984ea3e6a9e2f30985b633))
- *(cli)* Show at most 160 columns of a source line - ([7f16533](https://github.com/laft-linux/stav/commit/7f16533ddfa1b1ec4332e5a0e076ad569ed6f4ed))
- *(cli)* Write each diagnostic in one piece - ([6611b91](https://github.com/laft-linux/stav/commit/6611b912e2c34bbcb945d45693892062c8b4e948))
- *(eval)* [**breaking**] Check calls through a function value by its type - ([689ea1c](https://github.com/laft-linux/stav/commit/689ea1c6aa715bff1e5f7b88fd695dee42a19d32))

  A call through a function value checks the arguments
  and the result against the function type of the called expression, or of
  the argument of a built-in function. A program that breaks a refinement
  in such a type now fails with E0803. No frozen corpus program changes.

- *(eval)* Copy a list that a single contribution sets - ([19cb775](https://github.com/laft-linux/stav/commit/19cb77511332c0c70e9c13911e71ce48548e70dc))
- *(eval)* Drop the parts of nested literals without recursion - ([91a7077](https://github.com/laft-linux/stav/commit/91a70770b8cb680571cfacc2cb63fc21932565e2))
- *(eval)* [**breaking**] Count the path of each symbol before copying it - ([17f89c8](https://github.com/laft-linux/stav/commit/17f89c87b94b54c1f79bba22c36a7e3dbd5d07f4))

  Each symbol in the output counts 256 bytes and the
  bytes of its path, type and text for `value_bytes`. An evaluation under
  a low limit can stop with `E0612` where it passed before.

- *(eval)* Release the storage of repeated set elements - ([3d15191](https://github.com/laft-linux/stav/commit/3d15191a163130927669173a80b5627336b87e09))
- *(eval)* [**breaking**] Count keys, names and merged data before copying them - ([542fc30](https://github.com/laft-linux/stav/commit/542fc303b7d94764fcfa4f66e83dc42c3000fdbb))

  The collections that a merge of `Data` reads, the label
  of a block and the key of an entry each time their statement runs, the
  type name of a parsed variant, the names of selected fields and a
  reference that names no block count for `value_bytes`. An evaluation
  under a low limit can stop with `E0611` or `E0612` where it passed
  before.

- *(eval)* [**breaking**] Count the storage of each collection - ([32d4256](https://github.com/laft-linux/stav/commit/32d4256abadfb4c3c0a6287b1e810b0c26d79a2a))

  Each list, set, map, struct and variant payload that
  evaluation builds counts 128 bytes for `value_bytes`, beside 16 for each
  element. An evaluation under a low limit can stop with `E0612` where it
  passed before.

- *(eval)* Spell out only the type names a value holds - ([19e0d6c](https://github.com/laft-linux/stav/commit/19e0d6c38915bfe9c0cf28f4798751bed4c5bbb0))
- *(eval)* [**breaking**] Count the rebuilding of a generic result - ([e05cdf0](https://github.com/laft-linux/stav/commit/e05cdf053f42bfc1f01a2d09714f869ecfce3524))

  The result of a call whose type names an instantiation
  of a generic type counts like the other copies of values. An evaluation
  under a low limit can stop with `E0611` or `E0612` where it passed
  before.

- *(eval)* [**breaking**] Count the reading of long strings - ([93cf968](https://github.com/laft-linux/stav/commit/93cf968c8883748a2785acad9b029374cd6cfb7d))

  A string of 64 bytes or more that is compared, sorted,
  looked up, given to a built-in function or checked against a refinement
  counts a step for each 64 bytes. An evaluation under a low limit can stop
  with `E0611` where it passed before.

- *(eval)* [**breaking**] Count the names of types in the bytes of a value - ([0dd6b29](https://github.com/laft-linux/stav/commit/0dd6b296176a3aa743022f5361b1ace8d540ede4))

  The names of types, fields and variants of a value that
  leaves the evaluation count for `value_bytes`. An evaluation under a low
  limit can stop with `E0612` where it passed before.

- *(eval)* [**breaking**] Count the bytes of the contributions a value splits into - ([1cdddbf](https://github.com/laft-linux/stav/commit/1cdddbf4d5701432a73fdf8d5e584f3a2c2fd0c4))

  Each contribution that a value splits into counts 768
  bytes for `value_bytes`, 24 for each step of its path and the bytes of
  its key. An evaluation under a low limit can stop with `E0612` where
  it passed before.

- *(eval)* [**breaking**] Count the bytes of a value that leaves the evaluation - ([03d69ad](https://github.com/laft-linux/stav/commit/03d69ad014d8809437678095df4ba11371108d26))

  The output, host arguments, call results, prepared
  values and the argument of `toJson` count for `value_bytes`, 256 bytes
  for each part and the bytes of its text. An evaluation under a low
  limit can stop with `E0612` where it passed before.

- *(eval)* [**breaking**] Charge a step for each pair of parts that is compared - ([55db786](https://github.com/laft-linux/stav/commit/55db786f86340b161589740985304752581b6196))

  Evaluations take more steps, and a comparison whose
  values expand past the step limit is E0611.

- *(eval)* [**breaking**] Charge a step for each part that leaves the evaluation - ([2b198e9](https://github.com/laft-linux/stav/commit/2b198e9e61d0adfc99795c5cf12e32629c80de3c))

  Evaluations take more steps, and a value whose
  repeated parts expand past the step limit is E0611.

- *(eval)* [**breaking**] Charge a step for each part that a type check visits - ([4120bb9](https://github.com/laft-linux/stav/commit/4120bb97a968b6d8ad4b959b0762394d9927d3c1))

  A program takes one more step for each part of a value
  that it checks against a refined type, and can reach a low step limit
  with E0611.

- *(eval)* [**breaking**] Charge a step for each part that a split visits - ([d94b59a](https://github.com/laft-linux/stav/commit/d94b59a6872955ba7c2b574f27e0898c88ccbb63))

  A program takes one more step for each part of a value
  that it contributes, and can reach a low step limit with E0611.

- *(eval)* Refuse JSON text over the string limit before writing it - ([3a71f34](https://github.com/laft-linux/stav/commit/3a71f34b9b9573710f6e08105651e8075e7e97fa))
- *(eval)* Compare two parts that values share once - ([cb6c240](https://github.com/laft-linux/stav/commit/cb6c240a6df9d229769a58efe3bdc8bf723920d6))
- *(eval)* Stop the merge of a shared value at the step limit - ([0f38e71](https://github.com/laft-linux/stav/commit/0f38e71fc5472d64920df5f7a3e9656001f9accc))
- *(eval)* Check a shared value once for each type - ([c5f760b](https://github.com/laft-linux/stav/commit/c5f760b2c90d9aa996258d7235de3fa2d717082a))
- *(eval)* [**breaking**] Check a record update against its declared type - ([4d9f773](https://github.com/laft-linux/stav/commit/4d9f7738e31fb23a133e6cec079ec5024aed3b0f))

  A record update that breaks a refinement of the type of
  its base stops with E0803. No program of the frozen corpus changes its
  result.

- *(eval)* Check overlapping selections once - ([0c1ee0f](https://github.com/laft-linux/stav/commit/0c1ee0fa5d1b4213e4f11c741420627c76cee13f))
- *(eval)* [**breaking**] Check the arguments of a refinement predicate - ([8545508](https://github.com/laft-linux/stav/commit/8545508dbb9584f21a9155f8693d01a22d060294))

  A refinement whose predicate gets an argument that breaks
  the refinement of its parameter stops with E0803. No program of the frozen
  corpus changes its result.

- *(eval)* [**breaking**] Check the refinements that a type argument adds - ([ae507c1](https://github.com/laft-linux/stav/commit/ae507c1a514496a41b0fa6f25ca333870d37a4f5))

  A value inside a generic struct or sum type, such as
  `Result`, that breaks a refinement of the type it is given stops with
  E0803. No program of the frozen corpus changes its result.

- *(eval)* [**breaking**] Check refinements inside values from the host - ([bfc415f](https://github.com/laft-linux/stav/commit/bfc415f94c96be068ddc371fb9c31a938f8ba15f))

  A host value, a result of a host function or an argument
  of a call from the host stops with E0803 when a field inside it breaks
  its refinement. No program of the frozen corpus changes its result.

- *(eval)* [**breaking**] Check the refinements on the keys of maps - ([7a9d482](https://github.com/laft-linux/stav/commit/7a9d482547464bb81997d0df8786e9d6507dac2d))

  A map with a key that breaks the refinement of its key
  type now stops with E0803, also when `parseJson` or `parseToml` reads it.
  No program of the frozen corpus changes its result.

- *(eval)* Name no useless priority for values that cannot merge - ([18ad05c](https://github.com/laft-linux/stav/commit/18ad05c4dca8aaf90e89acc939a89f4a376558b9))
- *(eval)* Name a priority in help only where it settles - ([4683c31](https://github.com/laft-linux/stav/commit/4683c3100fb6af8a6a5eed8d0885907cfe45d80e))
- *(lsp)* End the server when its input ends - ([63983ee](https://github.com/laft-linux/stav/commit/63983ee6f65edb8bb11afa5d00280485360294e5))
- *(lsp)* Analyze an entry whose root struct is an alias - ([67ee370](https://github.com/laft-linux/stav/commit/67ee370842da048812bcc82920e46b60ad624577))
- *(lsp)* Read an entry open under a linked name from its buffer - ([6545725](https://github.com/laft-linux/stav/commit/654572522e5720aa1c7e9b34ad60b7fe127972b6))
- *(lsp)* Refresh the open files that read a changed file - ([1ba04d9](https://github.com/laft-linux/stav/commit/1ba04d95934ab680af6fad2af5b3e6e43695e683))
- Walk deeply nested types on a small stack - ([48dd34c](https://github.com/laft-linux/stav/commit/48dd34c731207cd508fb093d5ec8db61474a56bc))
- Read source nested to the limit on a small stack - ([8032461](https://github.com/laft-linux/stav/commit/803246152c11fca9415ca103e8f55fd4257cdef4))
- Read a relative interface without a user directory - ([edcb111](https://github.com/laft-linux/stav/commit/edcb1111e0fb3f8d38d768e916aa7a2de47bd685))

### 🚜 Refactor

- *(eval)* Delete the walk of compound expressions - ([63f5dd6](https://github.com/laft-linux/stav/commit/63f5dd6c53380eec79090c3d804dd2bd2310a911))
- *(eval)* Stop where a unit breaks an invariant - ([1d6d0ce](https://github.com/laft-linux/stav/commit/1d6d0ced01ddc8a3d0af3cc479d342807cbd9c15))

### 📚 Documentation

- *(eval)* Say why expressions have two evaluators - ([5fc2385](https://github.com/laft-linux/stav/commit/5fc238512ab56f27f36937aea9b7e5800d6808cb))
- *(stav)* Correct the peak of the recipes example - ([c7a3239](https://github.com/laft-linux/stav/commit/c7a323937a234c8e52a33bcd4cf117c647f89e81))

### ⚡ Performance

- *(check)* Find types without a value in one pass - ([22459bf](https://github.com/laft-linux/stav/commit/22459bfba9c5cb1f79aaf49f5efb293e1fb42271))
- *(check)* Find the maps of references without copied paths - ([59b6cc1](https://github.com/laft-linux/stav/commit/59b6cc19c11e0fbdd2e09b2682cd6d4fcac636a1))
- *(check)* Share source texts and walk tokens in place - ([798b007](https://github.com/laft-linux/stav/commit/798b007eecb2075bfdfd90332f8e064faeeb258f))
- *(check)* Look up only the field that a statement names - ([41ea0c4](https://github.com/laft-linux/stav/commit/41ea0c48c2a422f295c7436e5cf72adbd7d1f7c9))
- *(check)* Find a field or a variant by a search in order - ([45d3aec](https://github.com/laft-linux/stav/commit/45d3aecb8a9848e3441c8cc63738b02316efd913))
- *(cli)* Allocate with mimalloc in musl builds - ([fe88591](https://github.com/laft-linux/stav/commit/fe885916332ce1d868aeeb80de311d13be7624d5))
- *(data)* Search for a given field onward from the last one - ([428b72d](https://github.com/laft-linux/stav/commit/428b72d6a56b6dd50a4533a6d9c34a2d6ce482b3))
- *(eval)* Write a known value without looking at marks - ([b3c2561](https://github.com/laft-linux/stav/commit/b3c2561d96993c9b462c042ac2cc7798c1baa371))
- *(eval)* Run what evaluations still walked as units - ([1ff7ba7](https://github.com/laft-linux/stav/commit/1ff7ba74e704653d75bb4cc761dbf239afedc91f))
- *(eval)* Emit instructions of the window directly - ([430421f](https://github.com/laft-linux/stav/commit/430421f15aebf60ff2342a9741d4e43b1263e7a9))
- *(eval)* Run validations on the register machine - ([fca1dbe](https://github.com/laft-linux/stav/commit/fca1dbeed90d8d2432a2d0cd2119a60020dec6a3))
- *(eval)* Build a literal of a statement part by part - ([befa46a](https://github.com/laft-linux/stav/commit/befa46a7283d8fe537cff38c556d7cd04a2b0405))
- *(eval)* Compile units of any size on the machine - ([b9f897c](https://github.com/laft-linux/stav/commit/b9f897c789b140ea6d09a2506cf5cef1b698b749))
- *(eval)* Compile every unit at its first run - ([0d5c255](https://github.com/laft-linux/stav/commit/0d5c2557cf0e47161348236a7f28aba24ea8a2ac))
- *(eval)* Never compile a unit that is one literal or name - ([07e6d96](https://github.com/laft-linux/stav/commit/07e6d9612193a0acca8cf341c115ece7733314fa))
- *(eval)* Lend the storage of the machine without copying it - ([b5a2480](https://github.com/laft-linux/stav/commit/b5a24805205188e6fdcfd3265387969376ea4e4a))
- *(eval)* Compile every unit to the same tables - ([e7b4506](https://github.com/laft-linux/stav/commit/e7b45061d661956f1d36aa0fdf2e1550859e0d32))
- *(eval)* Find the free locals of a unit in one range of nodes - ([6b9fd07](https://github.com/laft-linux/stav/commit/6b9fd0793258794e7bc46ac2ea7e5526e530b730))
- *(eval)* Run calls that leave out an optional argument - ([68905d8](https://github.com/laft-linux/stav/commit/68905d8a2d8c1608bfcc665e4b4aa0f9099106d5))
- *(eval)* Run paths, named alternatives and keys on the machine - ([191671c](https://github.com/laft-linux/stav/commit/191671c7d9a5a1ab5e1ecf874a26d828aef6bc7f))
- *(eval)* Run code that makes parts on the machine - ([8a58522](https://github.com/laft-linux/stav/commit/8a585227f6b3bd9ac1bb0184482a04f232524079))
- *(eval)* Run code that reads self on the machine - ([4723366](https://github.com/laft-linux/stav/commit/4723366aa40581f7a8febb4dbdbe267ec68105b1))
- *(eval)* Run function values and host calls on the machine - ([d2d3b53](https://github.com/laft-linux/stav/commit/d2d3b534a478986df7665b69a8e79dff267d6cf3))
- *(eval)* Run variants, match and try on the machine - ([e0d1dff](https://github.com/laft-linux/stav/commit/e0d1dff4ba2cbda2528efc4fbc8d81ff1b881afb))
- *(eval)* Run strings and maps on the machine - ([d53b280](https://github.com/laft-linux/stav/commit/d53b280ae70e896e51ff595f6c5f58f65617a5bb))
- *(eval)* Run lists and their loops on the machine - ([1d2dc22](https://github.com/laft-linux/stav/commit/1d2dc2210c66f56657a326c8887aa23a98795b0e))
- *(eval)* Run structs and options on the machine - ([aeab3fc](https://github.com/laft-linux/stav/commit/aeab3fcc3eb769f0b283af2e7e3cda5ad464c762))
- *(eval)* Count the block after a call without a dispatch - ([29b4ea3](https://github.com/laft-linux/stav/commit/29b4ea31a0eae90a62a0f9968375bf8934313258))
- *(eval)* Compile callbacks into loops over a range - ([1cad352](https://github.com/laft-linux/stav/commit/1cad3522c6d6182910c674f0a9f98b1a87739dda))
- *(eval)* Call functions of numbers without native stack - ([7410cb2](https://github.com/laft-linux/stav/commit/7410cb26dc977e3231ff0f9f74140749c4096a6f))
- *(eval)* Compile expressions of numbers that run again - ([0ee2d54](https://github.com/laft-linux/stav/commit/0ee2d54e9d141db5f407e1976beae1c58cdc65d0))
- *(eval)* Skip passes over attributes that cannot matter - ([ef80e14](https://github.com/laft-linux/stav/commit/ef80e14d50267b9a158326641b54098522718dc7))
- *(eval)* Free the contributions before the output is built - ([83024b3](https://github.com/laft-linux/stav/commit/83024b3421297beaa217329db8d086d58dee5dad))
- *(eval)* Keep the places of a value in flat lists - ([4faac4c](https://github.com/laft-linux/stav/commit/4faac4c9343a5784267cde0e39e224798ddbcae7))
- *(eval)* Order attributes without a graph if none read `self` - ([9ca8bca](https://github.com/laft-linux/stav/commit/9ca8bcaee3a4d79fae5249327bba123744d06e2d))
- *(eval)* Look up shared steps of contribution paths once - ([2edcbb5](https://github.com/laft-linux/stav/commit/2edcbb55e9f76535596f7698e30893b8ce298699))
- *(eval)* Size the paths of a split and the fields of the output - ([5eeb13e](https://github.com/laft-linux/stav/commit/5eeb13eedb4d7bf00a9a8942ae7d1f0e49db60d0))
- *(eval)* Record many contributions to one attribute with sets - ([f9b02cf](https://github.com/laft-linux/stav/commit/f9b02cfd83e5ba17c7ac49c9b1818f1929adfaa4))
- *(lexer)* Scan runs of plain bytes without decoding them - ([3d554fd](https://github.com/laft-linux/stav/commit/3d554fddd7f3f55c75fdf08b2069148bc585b3b5))
- *(parser)* Remember the token the grammar sees next - ([c23d89c](https://github.com/laft-linux/stav/commit/c23d89c013142b153ec85469fd480a07768bdde7))
- *(render)* Prove a data document with the reader - ([45e4035](https://github.com/laft-linux/stav/commit/45e403550a1ca4317724823fd8ae76c02e5cbb27))
- *(stav)* Find a column without counting from the line start - ([87ad942](https://github.com/laft-linux/stav/commit/87ad942ca906bf80bf9b0bfea7837734f48147ac))
- *(syntax)* Keep tokens and tree in 32-bit lists - ([c92fbcd](https://github.com/laft-linux/stav/commit/c92fbcdd2bb6415bd7c8b2651b93fae3b4336de5))

### 🧪 Testing

- *(call)* Start the first calls of a program together - ([8804456](https://github.com/laft-linux/stav/commit/8804456e9c71bee18f4a428588bf5129cca044e1))
- *(call)* Time a cancelled call by its fastest attempt - ([78b6d0d](https://github.com/laft-linux/stav/commit/78b6d0defc147f30eb5dae29bb594b1602327a40))
- *(cli)* Compare only the settings that a terminal has - ([1e6a46f](https://github.com/laft-linux/stav/commit/1e6a46f980bd242449da69966fae000a889d8ff5))
- *(cli)* Fail when an interrupted command goes on - ([9f1dda3](https://github.com/laft-linux/stav/commit/9f1dda3645e22b75ce70959f593cec2c191812e7))
- *(cli)* Give the nesting test a stack for unoptimized builds - ([df90d42](https://github.com/laft-linux/stav/commit/df90d42403c35079e6cab141446d12a905ec436d))
- *(eval)* Hold the machine to recorded results - ([b2dd5cf](https://github.com/laft-linux/stav/commit/b2dd5cf1a0d505eef3a8bc1d164755c31b8f62e6))
- *(eval)* Cover arguments across the end of the window - ([6dfd60a](https://github.com/laft-linux/stav/commit/6dfd60a2e0ab096bf8b4d3518e4d9c3bcecb24c8))
- *(eval)* Reuse the register of a local that ended - ([8fec8b0](https://github.com/laft-linux/stav/commit/8fec8b0684423b3d0dafecf69951a9d4ec0b9cd0))
- *(eval)* Hold the names around a part to the walk - ([87b0ee1](https://github.com/laft-linux/stav/commit/87b0ee1a804ad44ec289f74e232104e9326c2dd1))
- *(eval)* Record what each program gives and costs - ([9b4118b](https://github.com/laft-linux/stav/commit/9b4118b930024d98d3a3e8608785cfc28bf3cbe2))
- *(eval)* Hold the data reader to a budget and document it - ([2236da6](https://github.com/laft-linux/stav/commit/2236da6501bb7ef231dc031625a77d924d56baac))
- *(fuzz)* Hold the machine to the walk - ([34f4fb0](https://github.com/laft-linux/stav/commit/34f4fb097fac500db27a1f27a16891e1222ebaa6))
- *(stav)* Measure how each construct scales - ([9c47218](https://github.com/laft-linux/stav/commit/9c472180ff1bb2a59f394e22d28e160d8aeb07a5))

### Build

- Keep the release profile in the workspace - ([2b33ef5](https://github.com/laft-linux/stav/commit/2b33ef5616e4272c1725660cd69f20f4a57b6493))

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
