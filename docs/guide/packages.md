# Packages

A **package** is a library with the files it needs, published as one archive. A program names the packages it uses in its `stav.pkg`, `stav fetch` downloads them and locks their contents, and the program imports them as `pkg/<name>`. A package runs nothing when it is read: a manifest is data only, and a check reads package files from the local cache and never from the network.

## Writing a package

A package is a directory with a `stav.pkg` at its top. The manifest names the package and the packages it uses. This page follows a package `greet`:

`greet/stav.pkg`:

<!-- The files of the package are written where the cache keeps them, so that -->
<!-- the program at the end of this page runs without a fetch. -->

<!-- file: cache/stav/pkgs/b3-ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3/stav.pkg -->

```stav
name    = "greet"
version = "1.0.0"
```

`name` matches `[a-z][a-z0-9-]{0,63}` and `version` is a string, written as a semantic version. The key that another package writes in `deps` is the name used in `pkg/<name>` and in the lock, whatever the package's own manifest calls itself and whatever the archive is called.

The file `lib.stav` next to the manifest is what `pkg/greet` imports. It is a library, as [imports and modules](/guide/modules) describes: declarations, top-level `let` bindings and imports, and no statements.

`greet/lib.stav`:

<!-- file: cache/stav/pkgs/b3-ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3/lib.stav -->

```stav
## The greeting for `name`.
fn hello(name: Str) -> Str = "hello, #{name}"
```

Every other `.stav` file of the package is a module, imported by its path below the package:

`greet/shout.stav`, imported as `pkg/greet/shout`:

<!-- file: cache/stav/pkgs/b3-ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3/shout.stav -->

```stav
import "./lib.stav" as greet

## The greeting of `lib.stav`, shouted.
fn hello(name: Str) -> Str = "#{greet.hello(name)}!"
```

Inside a package, the rules of the program's own files hold with these changes:

- A relative import, such as `./lib.stav`, stays inside the package. A path that leaves it is [`E0702`](/reference/error-codes#e0702), and so is a path literal, because a package has no import root of its own. A program passes a `Path` to the package instead.
- `pkg/<name>` names a dependency of the package's own manifest, not of the program's. A package cannot use a dependency it did not declare, and the program cannot use a dependency that only a package declares.
- A package imports `std/...` modules like any file, and no host module. A host module may hold what the host meant for its own files, so the host allows one for packages explicitly, with `Packages::allow_host_module`.

## Using a package

A program names its packages in its own `stav.pkg`, with the `https://` URL of their archives:

`stav.pkg` in the program's directory:

<!-- file: stav.pkg -->

```stav
name    = "app"
version = "1.0.0"

deps.greet.url = "https://example.org/download/greet-1.0.0.tar.gz"
```

`stav fetch` downloads every package, and the packages they declare, into the cache `$XDG_CACHE_HOME/stav/pkgs/`, or `~/.cache/stav/pkgs/` when that variable is unset. It writes `stav.lock` next to the manifest, with each package's version, URL and the hash of its files:

<!-- file: stav.lock -->

```json
{
  "format": 1,
  "packages": {
    "greet": {
      "hash": "b3:ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3",
      "url": "https://example.org/download/greet-1.0.0.tar.gz",
      "version": "1.0.0"
    }
  }
}
```

The program then imports the package, or one module of it:

`main.stav`:

<!-- file: main.stav -->

```stav
import "pkg/greet" as greet
import "pkg/greet/shout" as shout

struct Root {
  plain: Str = greet.hello("world")
  loud:  Str = shout.hello("world")
}
```

<!-- run: eval main.stav -->

```json
{
  "plain": "hello, world",
  "loud": "hello, world!"
}
```

[`stav check`](/reference/cli#stav-check), `stav eval` and `stav call` find the manifest in the import root, which is the directory of the entry file unless `--root-dir` names a wider one. They read the lock and check the program against the packages in the cache. [`stav fetch`](/reference/cli#stav-fetch) is what verifies a package: it checks each downloaded archive against the hash of the lock. A check trusts the cache and reads the files the cache holds under that hash:

- No `stav.lock` next to the manifest is [`E0723`](/reference/error-codes#e0723). Run `stav fetch`.
- A locked package that is not in the cache is [`E0721`](/reference/error-codes#e0721). Run `stav fetch`, which downloads only what the cache lacks.
- A file edited in the cache is not noticed: a check trusts the cache, and `stav fetch` leaves a tree that the cache already holds. To check a tree against the lock again, remove it from `cache/stav/pkgs/` and run `stav fetch`, which downloads it again and refuses a differing archive with [`E0722`](/reference/error-codes#e0722).
- A dependency whose URL in `stav.pkg` differs from the lock is [`E0723`](/reference/error-codes#e0723), after the URL was changed. Run `stav fetch --update`, or `stav fetch --update greet` for one package, to download the new archive and rewrite the lock.
- An archive whose files differ from the locked hash is [`E0722`](/reference/error-codes#e0722). The fetch stops and leaves the lock as it was.

Commit `stav.lock` with the program. Every check of the program then reads the same trees from the cache, on every machine, as long as the cache holds what the lock names.

Two packages may depend on one name at different URLs. The program's manifest settles it: add the name to the program's `stav.pkg` with the URL to use, and `stav fetch` gives that package to both. Without an entry, it is [`E0720`](/reference/error-codes#e0720).

## A package on this machine

<!-- scratch -->

While a package is being written, keep it in a directory next to the program and declare it by `path` instead of `url`. The path is relative to the directory of the manifest, or absolute:

`stav.pkg` in the program's directory:

<!-- file: stav.pkg -->

```stav
name    = "app"
version = "1.0.0"

deps.greet.path = "vendor/greet"
```

The package is an ordinary package directory. `vendor/greet/stav.pkg`:

<!-- file: vendor/greet/stav.pkg -->

```stav
name    = "greet"
version = "1.0.0"
```

`vendor/greet/lib.stav`:

<!-- file: vendor/greet/lib.stav -->

```stav
## The greeting for `name`.
fn hello(name: Str) -> Str = "hello, #{name}"
```

`vendor/greet/shout.stav`:

<!-- file: vendor/greet/shout.stav -->

```stav
import "./lib.stav" as greet

## The greeting of `lib.stav`, shouted.
fn hello(name: Str) -> Str = "#{greet.hello(name)}!"
```

`main.stav` is the program of the page:

<!-- file: main.stav -->

```stav
import "pkg/greet" as greet
import "pkg/greet/shout" as shout

struct Root {
  plain: Str = greet.hello("world")
  loud:  Str = shout.hello("world")
}
```

`stav fetch` reads the manifest of the package, downloads nothing for it and copies nothing into the cache. It records the path in `stav.lock`, with the version it found and no hash:

<!-- run: fetch -->

The lock it wrote, with the path exactly as the manifest declares it:

<!-- file: stav.lock -->

```json
{
  "format": 1,
  "packages": {
    "greet": {
      "path": "vendor/greet",
      "version": "1.0.0"
    }
  }
}
```

The program imports it like any package, and an edit in `vendor/greet` is seen by the next check without a fetch:

<!-- run: eval main.stav -->

```json
{
  "plain": "hello, world",
  "loud": "hello, world!"
}
```

A dependency is declared with a `url` or with a `path`, never both and never neither, which is [`E0724`](/reference/error-codes#e0724). Only the program's own manifest may use `path`: a package that declares one is [`E0726`](/reference/error-codes#e0726), in `stav fetch` and in every check, because a downloaded package must not name a directory of the machine that checks it. The packages a local package declares are fetched like any other. The program's manifest settles the name of a local package too, so two packages may declare it and the program adds it once, by path.

The lock is committed with the program like any lock. On a machine where the directory does not exist, a check fails and says that it cannot read the directory, so a path is for a package that every user of the program has, or for one that is not published yet.

## Publishing a package

Pack the package directory as a `.tar.gz` or `.tar.xz` archive and serve it over `https://`. The package root is the directory that holds `stav.pkg`, and the archive may hold that directory or its contents:

```sh
tar -C greet -czf greet-1.0.0.tar.gz .      # the files of greet at the top level
tar -czf greet-1.0.0.tar.gz greet          # greet as the single top-level directory
```

Both give the same package, because it is identified by the hash of its files. An archive whose top level has no `stav.pkg` and is not a single directory that holds it has no package root and is [`E0725`](/reference/error-codes#e0725).

A tag archive of a GitHub repository works as it is. When the package is the repository itself, with `stav.pkg` at its root, GitHub packs the repository into one directory, which becomes the package root. The package of this page is published this way, as `laft-linux/greet` tagged `v1.0.0`: `https://github.com/laft-linux/greet/archive/refs/tags/v1.0.0.tar.gz` holds the files under `greet-1.0.0/`, and locks to the hash of the lock above.

The URL of the archive ends in `.tar.gz` or `.tar.xz`. The archive holds regular files and directories only: links, device files and paths that leave the archive are refused. It is at most 64 MiB, and expands to at most 256 MiB in 20 000 entries.

An archive is identified by the hash of its files, not of its bytes, so packing the same files again does not invalidate a lock. Changing a file does: a machine that does not have the old files in its cache reports [`E0722`](/reference/error-codes#e0722) at its next fetch, and one that has them keeps using them. Publish a new version under a new URL instead of replacing an archive, and leave the old one where it is.

The command reference lists the flags of [`stav fetch`](/reference/cli#stav-fetch) that raise the archive limits for one run, and [`E0724`](/reference/error-codes#e0724) lists what a manifest may hold.
