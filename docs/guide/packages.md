# Packages

A **package** is a library with the files it needs, published as one archive. A program names the packages it uses in its `stav.pkg.stav`, `stav fetch` downloads them and locks their contents, and the program imports them as `pkg/<name>`. A package runs nothing when it is read: a manifest is data only, and a check reads package files from the local cache and never from the network.

Run `stav check <dir>/stav.pkg.stav` to validate the manifest alone. In a package directory, `stav check <dir>` checks the manifest first and then checks the current lock if present. It accepts a manifest with no lock and gives migration guidance if only the legacy lock is present. These checks do not resolve dependencies. A read-only check can follow a valid symbolic link to a lock.

## Migrating a manifest

On Linux, Android, Apple platforms and Redox, `stav fetch <dir>` can rename a local `stav.pkg` and resolve the package dependencies. If `stav.pkg` is a symbolic link to a valid manifest, fetch renames the link and preserves its target.

If both filenames exist, fetch reports a conflict and preserves both entries, even if one is a dangling symbolic link. Preserve the contents of both entries and their symbolic link targets. For example, `stav check stav.pkg.stav` can succeed when that name links to `stav.pkg` through another file. Before removing the legacy name, make sure the intended manifest works as `stav.pkg.stav` independently of `stav.pkg`. Then run `stav fetch <dir>` again.

Automatic migration requires filesystem support for an atomic rename that refuses an existing destination. On platforms or filesystems without this operation, verify that the stored source name is exactly `stav.pkg` and that no entry occupies `stav.pkg.stav`. A dangling symbolic link or an existing entry reached through another spelling occupies the destination. Only when the destination is unused, rename the manifest manually and run `stav fetch <dir>`.

If only the old name exists and it is a broken symbolic link, repair its target before running fetch. Fetch refuses to migrate any directory inside the active package cache. This also applies when a directory link leads through a cache entry to external storage. To update a cached package, migrate the manifest in its source and publish a new archive.

The CLI and editor check a downloaded manifest with the package schema even when you open it directly or check a program beside it. This applies to `pkgs/b3-<hash>/stav.pkg.stav` in the active cache, where `<hash>` is 64 lowercase hexadecimal digits, and to symbolic links to that manifest. A file reached through the reserved manifest name remains a manifest even if a further symbolic link points to an ordinary filename. A local root elsewhere may declare path dependencies. To check a program in a downloaded package, check the program that imports it from the consuming project, or fetch and check a local copy of the package.

## Writing a package

A package is a directory with a `stav.pkg.stav` at its top. The manifest names the package and the packages it uses. This page follows a package `greet`:

`greet/stav.pkg.stav`:

<!-- The files of the package are written where the cache keeps them, so that -->
<!-- the program at the end of this page runs without a fetch. -->

<!-- file: cache/stav/pkgs/b3-05c61ad944f9b7a5eddc8dbcb8a0de71956901a3fa876968159a0501f8aa8e12/stav.pkg.stav -->

```stav
name    = "greet"
version = "1.0.0"
```

`name` matches `[a-z][a-z0-9-]{0,63}` and `version` is a string, written as a semantic version. The key that another package writes in `deps` is the name used in `pkg/<name>` and in the lock, whatever the package's own manifest calls itself and whatever the archive is called.

A package that uses something that an older Stav lacks, such as a new built-in function, can name the oldest release that it works with:

```stav
name    = "greet"
version = "1.0.0"
stav    = "0.6"
```

An older Stav then stops with [`E0735`](/reference/error-codes#e0735), which names both releases, instead of an error about the part that it does not know. The release has two or three numbers and is a minimum. There is no maximum, because a newer Stav still reads older files, as [editions](/reference/editions) describe. A Stav from before this field refuses a manifest that has it, so leave it out of a package that still supports one.

The file `lib.stav` next to the manifest is what `pkg/greet` imports. It is a library, as [imports and modules](/guide/modules) describes: declarations, top-level `let` bindings and imports, and no statements.

`greet/lib.stav`:

<!-- file: cache/stav/pkgs/b3-05c61ad944f9b7a5eddc8dbcb8a0de71956901a3fa876968159a0501f8aa8e12/lib.stav -->

```stav
## The greeting for `name`.
fn hello(name: Str) -> Str = "hello, #{name}"
```

Stav reserves `stav.pkg.stav` and `stav.lock.stav` for the package manifest and lock. It also reserves their legacy names, `stav.pkg` and `stav.lock`. None can supply program source, an import, an include, a host interface or a source of block labels. A lock alone does not make a directory a package.

Imports and includes reject the literal filenames `stav.pkg.stav` and `stav.lock.stav` before filesystem lookup, even on case-insensitive volumes. For ordinary files stored as `STAV.PKG.stav` or `STAV.LOCK.stav`, use that stored spelling in imports and includes. Files named `pkg.stav`, `lock.stav` or `demo.config.stav` are also ordinary source files.

If a different spelling or a symbolic link resolves to a reserved file, Stav still treats it as a manifest or lock. If Stav cannot distinguish an alias from a separate directory entry, use the exact stored name or allow directory listing.

`greet/shout.stav`, imported as `pkg/greet/shout`:

<!-- file: cache/stav/pkgs/b3-05c61ad944f9b7a5eddc8dbcb8a0de71956901a3fa876968159a0501f8aa8e12/shout.stav -->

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

A program names its packages in its own `stav.pkg.stav`, with the `https://` URL of their archives:

`stav.pkg.stav` in the program's directory:

<!-- file: stav.pkg.stav -->

```stav
name    = "app"
version = "1.0.0"

deps.greet.url = "https://example.org/download/greet-1.0.0.tar.gz"
```

`stav fetch` downloads every package, and the packages they declare, into the cache `$XDG_CACHE_HOME/stav/pkgs/`, or `~/.cache/stav/pkgs/` when that variable is unset. It writes `stav.lock.stav` next to the manifest, with each package's version, URL and the hash of its files:

<!-- file: stav.lock.stav -->

```stav
# Generated by stav fetch.
format   = 1
packages = exact(
  {
    "greet" = {
      version = "1.0.0",
      url     = "https://example.org/download/greet-1.0.0.tar.gz",
      hash    = "b3:05c61ad944f9b7a5eddc8dbcb8a0de71956901a3fa876968159a0501f8aa8e12",
      path    = none,
    },
  },
)
```

<!-- run: check . -->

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

- A program check needs a readable `stav.lock.stav` next to the manifest, even for a package with no dependencies. A missing lock is [`E0723`](/reference/error-codes#e0723). Run `stav fetch` to create it or convert a legacy JSON lock. If the current lock exists but is invalid, check it directly with `stav check stav.lock.stav` and correct it or restore a valid copy.
- A locked package that is not in the cache is [`E0721`](/reference/error-codes#e0721). Run `stav fetch`, which downloads only what the cache lacks.
- A locked package whose cached tree has only the legacy manifest `stav.pkg` also gives [`E0721`](/reference/error-codes#e0721). Once an archive containing `stav.pkg.stav` is available, run `stav fetch --update <name>` from the consuming package. Renaming the manifest changes the tree hash, even at the same URL. Fetch records the new hash and preserves the old tree.
- A file edited in the cache is not noticed: a check trusts the cache, and `stav fetch` leaves a tree that the cache already holds. To check a tree against the lock again, remove it from `cache/stav/pkgs/` and run `stav fetch`, which downloads it again and refuses a differing archive with [`E0722`](/reference/error-codes#e0722).
- A dependency whose URL in `stav.pkg.stav` differs from the lock is [`E0723`](/reference/error-codes#e0723), after the URL was changed. Run `stav fetch --update`, or `stav fetch --update greet` for one package, to download the new archive and rewrite the lock.
- An archive whose files differ from the locked hash is [`E0722`](/reference/error-codes#e0722). The fetch stops and leaves the lock as it was.

Commit `stav.lock.stav` with the program. Every check of the program then reads the same trees from the cache, on every machine, as long as the cache holds what the lock names.

Two packages may depend on one name at different URLs. The program's manifest settles it: add the name to the program's `stav.pkg.stav` with the URL to use, and `stav fetch` gives that package to both. Without an entry, it is [`E0720`](/reference/error-codes#e0720).

## Migrating a JSON lock

Keep the JSON file under its original name, `stav.lock`, and run `stav fetch` in the package directory. Fetch validates the pins and resolves the dependencies before writing `stav.lock.stav`. If the JSON is malformed or repeats a package name, fetch stops and leaves the original file in place. Restore a valid copy with the intended pins before retrying. A rename alone leaves JSON where Stav expects a data document. Program and editor checks never migrate either file.

Fetch requires a regular file with the exact stored legacy name. It refuses symbolic links at either lock name, including dangling links. If both names exist, fetch preserves both. Back up both entries and any link targets, compare the pins, and keep the intended lock as an independent regular file under the name for its format. Move the other entry aside before retrying.

Fetch removes the original JSON only after it installs and syncs the new lock. A failed migration can therefore leave both names in place. If the filesystem cannot safely create the new file without replacing another entry, keep the original and retry in a copy of the package on a filesystem that supports that operation. For an unsupported lock format, use a Stav binary that understands it or restore a compatible lock with the intended pins.

## A package on this machine

<!-- scratch -->

While a package is being written, keep it in a directory next to the program and declare it by `path` instead of `url`. The path is relative to the directory of the manifest, or absolute:

`stav.pkg.stav` in the program's directory:

<!-- file: stav.pkg.stav -->

```stav
name    = "app"
version = "1.0.0"

deps.greet.path = "vendor/greet"
```

The package is an ordinary package directory. `vendor/greet/stav.pkg.stav`:

<!-- file: vendor/greet/stav.pkg.stav -->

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

`stav fetch` reads the manifest of the package, downloads nothing for it and copies nothing into the cache. It records the path in `stav.lock.stav`, with the version it found and no hash:

<!-- run: fetch -->

The lock it wrote, with the path exactly as the manifest declares it:

<!-- run: fmt --check stav.lock.stav -->

<!-- run: fmt - < stav.lock.stav -->

```stav
# Generated by stav fetch.
format   = 1
packages = exact(
  { "greet" = { version = "1.0.0", url = none, hash = none, path = "vendor/greet" } },
)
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

Pack the package directory as a `.tar.gz` or `.tar.xz` archive and serve it over `https://`. The package root is the directory that holds `stav.pkg.stav`, and the archive may hold that directory or its contents:

```sh
tar -C greet -czf greet-1.0.0.tar.gz .      # the files of greet at the top level
tar -czf greet-1.0.0.tar.gz greet          # greet as the single top-level directory
```

Both give the same package, because it is identified by the hash of its files. An archive whose top level has no `stav.pkg.stav` and is not a single directory that holds it has no package root and is [`E0725`](/reference/error-codes#e0725).

To migrate a published package that contains only `stav.pkg`, rename the manifest in the package source and publish a new archive. The new filename changes the package tree hash.

The URL of the archive ends in `.tar.gz` or `.tar.xz`. The archive holds regular files and directories only: links, device files and paths that leave the archive are refused. It is at most 64 MiB, and expands to at most 256 MiB in 20 000 entries.

An archive is identified by the hash of its files, not of its bytes, so packing the same files again does not invalidate a lock. Changing a file does: a machine that does not have the old files in its cache reports [`E0722`](/reference/error-codes#e0722) at its next fetch, and one that has them keeps using them. Publish a new version under a new URL instead of replacing an archive, and leave the old one where it is.

The command reference lists the flags of [`stav fetch`](/reference/cli#stav-fetch) that raise the archive limits for one run, and [`E0724`](/reference/error-codes#e0724) lists what a manifest may hold.
