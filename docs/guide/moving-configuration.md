# Moving a configuration

An application that reads JSON, TOML or YAML can keep doing so while its configuration moves to Stav. `stav import` writes the first program from the file that exists, and `stav eval` prints the value in the format that the application reads. This page moves a YAML file, first with the command and then by hand.

## The first program

This file describes three services. Two of them share their limits through an anchor:

<!-- file: deploy.yaml -->

```yaml
# The services of the shop.
region: eu-west
log_level: info

services:
  web:
    image: registry.example.com/web:2.4
    port: 8080
    replicas: 3
    limits: &small { memory: 256, restart: on-failure }
  worker:
    image: registry.example.com/worker:2.4
    port: 8081
    replicas: 2
    limits: *small
  db:
    image: registry.example.com/db:16
    port: 5432
    replicas: 1
    limits: { memory: 2048, restart: always }
```

`stav import` reads it and prints a program:

<!-- run: import deploy.yaml -->

```stav
struct Root {
  region:    Str
  log_level: Str
  services:  Map<Str, Service> block service
}

struct Service {
  image:    Str
  port:     Int
  replicas: Int
  limits:   Limits
}

struct Limits {
  memory:  Int
  restart: Str
}

region    = "eu-west"
log_level = "info"

service web {
  image    = "registry.example.com/web:2.4"
  port     = 8080
  replicas = 3
  limits { memory = 256, restart = "on-failure" }
}
service worker {
  image    = "registry.example.com/worker:2.4"
  port     = 8081
  replicas = 2
  limits { memory = 256, restart = "on-failure" }
}
service db {
  image    = "registry.example.com/db:16"
  port     = 5432
  replicas = 1
  limits { memory = 2048, restart = "always" }
}
```

The command compared the value of this program with the file before it printed anything, so nothing is lost but the comments. Redirect the output to a file to keep it:

```sh
stav import deploy.yaml > deploy.stav
```

The services have the same keys, so they became a `Map<Str, Service>` whose entries are written as blocks. The alias of the anchor became a copy, because an import keeps the data and not the way it was written. [The reference](/reference/cli#stav-import) lists the rules.

## What the command cannot know

The types of the first program say what this one file holds, and nothing about other values that would be right or wrong. `port` is an `Int`, so `80800` passes. `restart` is a `Str`, so a typing mistake passes too. The author of the file knows more:

- `log_level` and `restart` have a few valid values. Each becomes a [sum type](/reference/types#sum-types), whose variants are the only values.
- A port, a number of replicas and an amount of memory have a range, and an image comes from one registry. Each becomes a [refinement](/reference/types#refinements), which is a condition after `where`.
- Most services have one replica and small limits. Those become [defaults](/guide/structuring), and the services that agree with them say nothing. They also replace the anchor.

This is the program after these changes:

<!-- file: deploy.stav -->

```stav
type LogLevel = debug | info | warn | error

type Restart = never | on-failure | always

struct Limits {
  memory:  Int where 64..=65536 = 256
  restart: Restart = on-failure
}

struct Service {
  image:    Str where matches(r"registry\.example\.com/.+")
  port:     Int where 1..=65535
  replicas: Int where 1..=20 = 1
  limits:   Limits = {}
}

struct Root {
  region:    Str
  log_level: LogLevel = info
  services:  Map<Str, Service> block service
}

region = "eu-west"

service web {
  image    = "registry.example.com/web:2.4"
  port     = 8080
  replicas = 3
}

service worker {
  image    = "registry.example.com/worker:2.4"
  port     = 8081
  replicas = 2
}

service db {
  image  = "registry.example.com/db:16"
  port   = 5432
  limits = { memory = 2048, restart = always }
}
```

## The same value

A step like this should change how the configuration is written and not what it says. `stav eval --canonical` prints a value as JSON with sorted keys on one line:

<!-- run: eval --canonical deploy.stav -->

```json
{"log_level":"info","region":"eu-west","services":{"db":{"image":"registry.example.com/db:16","limits":{"memory":2048,"restart":"always"},"port":5432,"replicas":1},"web":{"image":"registry.example.com/web:2.4","limits":{"memory":256,"restart":"on-failure"},"port":8080,"replicas":3},"worker":{"image":"registry.example.com/worker:2.4","limits":{"memory":256,"restart":"on-failure"},"port":8081,"replicas":2}}}
```

The program that `stav import` printed gives exactly the same line, so comparing the two outputs after every change shows whether the value is still the same. Once the types are right, the application reads the output of `stav eval -o yaml deploy.stav` in place of the old file.

## What the types catch

With the new types, a mistake is an error before any value is printed. Here the last service has a misspelled variant:

<!-- file: broken.stav -->

```stav
type LogLevel = debug | info | warn | error

type Restart = never | on-failure | always

struct Limits {
  memory:  Int where 64..=65536 = 256
  restart: Restart = on-failure
}

struct Service {
  image:    Str where matches(r"registry\.example\.com/.+")
  port:     Int where 1..=65535
  replicas: Int where 1..=20 = 1
  limits:   Limits = {}
}

struct Root {
  region:    Str
  log_level: LogLevel = info
  services:  Map<Str, Service> block service
}

region = "eu-west"

service web {
  image    = "registry.example.com/web:2.4"
  port     = 8080
  replicas = 3
}

service worker {
  image    = "registry.example.com/worker:2.4"
  port     = 8081
  replicas = 2
}

service db {
  image  = "registry.example.com/db:16"
  port   = 5432
  limits = { memory = 2048, restart = allways }
}
```

<!-- run: check broken.stav -->

```text
error[E0302]: unknown name `allways`, which is not a variant of `Restart`
   ┌─ broken.stav:40:39
   │
40 │   limits = { memory = 2048, restart = allways }
   │                                       ^^^^^^^
   │
   = help: did you mean `always`?

```

[Structuring configuration](./structuring) continues from here, with blocks, defaults and merging in more depth.
