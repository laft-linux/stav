# Installation

Stav comes in two pieces. The `stav` command formats, checks and evaluates programs. The `stav` crate is the whole language as a Rust library, for programs that embed it.

## The `stav` command

The command is published on crates.io as `stav-cli`. Install it with cargo:

```sh
cargo install stav-cli
```

Building it needs Rust 1.89 or newer. If your toolchain is older, update it with `rustup update stable` first.

Check that the command is on your `PATH`:

```sh
stav --version
```

It prints the version, followed by the commit the binary was built from when the build knows it. A build from crates.io or from a checkout knows it.

### Prebuilt binaries

Every release on [GitHub](https://github.com/laft-linux/stav/releases) has a statically linked `stav` for Linux on x86_64 and aarch64. It runs on any distribution without Rust installed. For aarch64, replace `x86_64` with `aarch64`:

```sh
curl -LO https://github.com/laft-linux/stav/releases/latest/download/stav-x86_64-linux.tar.xz
tar -xf stav-x86_64-linux.tar.xz stav
install -m755 stav ~/.local/bin/
```

### From a checkout

To build the latest development version, clone the repository and install the command from it:

```sh
git clone https://github.com/laft-linux/stav
cd stav
cargo install --path crates/stav-cli
```

`stav init` writes a small program as `app.stav` into the current directory and prints the command that evaluates it:

```sh
stav init
stav eval app.stav
```

## The library

To embed Stav in a Rust program, add the `stav` crate. Add `serde` with its `derive` feature as well if you want to read values into your own types:

```sh
cargo add stav
cargo add serde --features derive
```

The library performs no I/O of its own and has a small dependency tree. [Embedding in Rust](./embedding) shows how to use it.

## Editor setup

Stav source files use the `.stav` extension, UTF-8 encoding and LF line endings. Indent with spaces. `stav lsp` is a language server that gives an editor diagnostics, hover, completion, formatting and highlighting, and [editor setup](./editors) shows how to configure Neovim, Helix, Emacs and other editors for it.

`stav fmt` lays files out in their canonical form, so it is worth running on save or before every commit:

```sh
stav fmt .
```

With a directory, `stav fmt` formats every `.stav` file below it. [The `stav` command](../reference/cli) describes every option.

## Next

[Write a first program](./first-program).
