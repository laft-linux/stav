# Compared with TOML

TOML is a good configuration format. It is easy to read, hard to misread and widely supported. It is also only data. It cannot say "the same again, but for staging", it cannot compute one value from another, and it cannot tell you that a value makes no sense.

Stav does not ask your application to give up TOML. It writes the TOML that the application reads. This page describes an online shop once in Stav, with seven apps in three environments, and compares it with the three TOML files that come out.

## What you write

Each app states only what is special about it. The hosts, the replica counts, the backups and the alerts are missing on purpose, because they follow from what is here.

<!-- file: shop.stav -->

```stav
import "./platform.stav" as platform

struct Root {
  hidden apps: Map<Str, platform.App> = {} block app

  dev:        platform.Deployment = platform.deploy(dev, 6_144, self.apps)
  staging:    platform.Deployment = platform.deploy(staging, 8_192, self.apps)
  production: platform.Deployment = platform.deploy(production, 20_480, self.apps)
}

app web {
  port  = 3000
  path  = "/"
  needs = [api]
}

app api {
  port     = 8000
  size     = medium
  critical = true
  path     = "/api"
  needs    = [catalog, orders, sessions]
}

app catalog {
  port  = 8001
  size  = medium
  store = postgres(storage_gb = 50)
}

app orders {
  port     = 8002
  size     = large
  critical = true
  needs    = [payments, mailer]
  store    = postgres(storage_gb = 200)
}

app payments {
  port     = 8003
  critical = true
  store    = postgres()
}

app sessions {
  port  = 8004
  store = redis(memory_mb = 1024)
}

app mailer { port = 8005 }

# The spring sale needs more room.
production.services.api.replicas = 12
```

The last line is an exception for one service in one environment. It wins over the derived value, and everything else about that service stays derived.

The rules live in `platform.stav`, which is written once and [shown below](#the-rules).

## What the application reads

::: details The rules in `platform.stav` {#the-rules}

<!-- file: platform.stav -->

```stav
type Env = dev | staging | production

type Size = small | medium | large

## Where an app keeps its data.
type Store =
  | postgres(storage_gb: Int where 10..=2000 = 20)
  | redis(memory_mb: Int where 64..=8192 = 256)

## What a team writes about its app.
struct App {
  port:     Int where 1024..=65535
  size:     Size = small
  critical: Bool = false
  path:     Option<Str>
  needs:    List<Ref<App>> = []
  store:    Option<Store>
}

struct Database {
  url:         Str
  capacity_mb: Int
  standby:     Bool
  backup_days: Int
}

struct Alert {
  condition: Str
  notify:    Str
}

struct Service {
  port:       Int
  replicas:   Int where 1..=50
  memory_mb:  Int
  public_url: Option<Str>
  env:        Map<Str, Str>
  database:   Option<Database>
  alert:      Option<Alert>
}

## Everything that one environment runs.
struct Deployment {
  limit_mb: Int
  services: Map<Str, Service>

  check memory(self.services) <= self.limit_mb : "the services need #{memory(self.services)} MB"
  check len(unique(ports(self.services))) == len(self.services) : "two services share a port"
}

fn memory(services: Map<Str, Service>) -> Int =
  fold(values(services), 0, fn(total, s) = total + s.replicas * s.memory_mb)

fn ports(services: Map<Str, Service>) -> List<Int> = map(values(services), fn(s) = s.port)

fn domain(env: Env) -> Str = match env {
  dev        => "shop.localhost"
  staging    => "staging.shop.example"
  production => "shop.example"
}

fn replicas(env: Env, critical: Bool) -> Int = match env {
  dev        => 1
  staging    => if critical { 2 } else { 1 }
  production => if critical { 4 } else { 2 }
}

fn memoryOf(size: Size) -> Int = match size {
  small  => 256
  medium => 512
  large  => 2048
}

## The address of every app that `app` needs.
fn links(env: Env, app: App, apps: Map<Str, App>) -> Map<Str, Str> =
  let names  = map(app.needs, fn(need) = toStr(need)),
      needed = filterMap(apps, fn(name, _) = contains(names, name))
  in {for name, other in needed -> "#{upper(name)}_URL" = "http://#{name}.#{domain(env)}:#{other.port}"}

fn database(env: Env, name: Str, app: App) -> Option<Database> =
  let live = env == production
  in match app.store {
    none                 => none
    postgres(storage_gb) => Database {
      url         = "postgres://#{name}-db.#{domain(env)}/#{name}",
      capacity_mb = if live { storage_gb * 1024 } else { 10 * 1024 },
      standby     = live && app.critical,
      backup_days = if live { 30 } else { 0 },
    }
    redis(memory_mb)     => Database {
      url         = "redis://#{name}-db.#{domain(env)}",
      capacity_mb = memory_mb,
      standby     = live && app.critical,
      backup_days = 0,
    }
  }

fn alert(name: Str, critical: Bool) -> Alert =
  if critical {
    Alert { condition = "error_rate(#{name}) > 0.1%", notify = "pager" }
  } else {
    Alert { condition = "error_rate(#{name}) > 1%", notify = "chat" }
  }

fn publicUrl(env: Env, path: Option<Str>) -> Option<Str> = match path {
  none => none
  p    => "https://#{domain(env)}#{p}"
}

## Derives one environment from the apps.
fn deploy(env: Env, limit_mb: Int, apps: Map<Str, App>) -> Deployment =
  Deployment {
    limit_mb,
    services = {for name, app in apps -> name = Service {
      port       = app.port,
      replicas   = replicas(env, app.critical),
      memory_mb  = memoryOf(app.size),
      public_url = publicUrl(env, app.path),
      env        = links(env, app, apps),
      database   = database(env, name, app),
      alert      = if env == production { alert(name, app.critical) } else { none },
    }},
  }
```

:::

One command prints one environment:

```sh
stav eval --path production -o toml shop.stav
```

The seven lines about `orders` become this:

<!-- run: eval --path production.services.orders -o toml shop.stav -->

```toml
port = 8002
replicas = 4
memory_mb = 2048

[env]
MAILER_URL = "http://mailer.shop.example:8005"
PAYMENTS_URL = "http://payments.shop.example:8003"

[database]
url = "postgres://orders-db.shop.example/orders"
capacity_mb = 204800
standby = true
backup_days = 30

[alert]
condition = "error_rate(orders) > 0.1%"
notify = "pager"
```

Every value has a reason. `MAILER_URL` and `PAYMENTS_URL` come from `needs` and carry the ports of those apps. The memory follows from `size`. There are four replicas, a standby database and a pager alert because the app is `critical` and this is production.

The whole file has 110 lines, and the files for `dev` and `staging` have 82 each. In TOML you would write and maintain all 274 of them.

::: details The whole production file

<!-- run: eval --path production -o toml shop.stav -->

```toml
limit_mb = 20480

[services.api]
port = 8000
replicas = 12
memory_mb = 512
public_url = "https://shop.example/api"

[services.api.env]
CATALOG_URL = "http://catalog.shop.example:8001"
ORDERS_URL = "http://orders.shop.example:8002"
SESSIONS_URL = "http://sessions.shop.example:8004"

[services.api.alert]
condition = "error_rate(api) > 0.1%"
notify = "pager"

[services.catalog]
port = 8001
replicas = 2
memory_mb = 512

[services.catalog.env]

[services.catalog.database]
url = "postgres://catalog-db.shop.example/catalog"
capacity_mb = 51200
standby = false
backup_days = 30

[services.catalog.alert]
condition = "error_rate(catalog) > 1%"
notify = "chat"

[services.mailer]
port = 8005
replicas = 2
memory_mb = 256

[services.mailer.env]

[services.mailer.alert]
condition = "error_rate(mailer) > 1%"
notify = "chat"

[services.orders]
port = 8002
replicas = 4
memory_mb = 2048

[services.orders.env]
MAILER_URL = "http://mailer.shop.example:8005"
PAYMENTS_URL = "http://payments.shop.example:8003"

[services.orders.database]
url = "postgres://orders-db.shop.example/orders"
capacity_mb = 204800
standby = true
backup_days = 30

[services.orders.alert]
condition = "error_rate(orders) > 0.1%"
notify = "pager"

[services.payments]
port = 8003
replicas = 4
memory_mb = 256

[services.payments.env]

[services.payments.database]
url = "postgres://payments-db.shop.example/payments"
capacity_mb = 20480
standby = true
backup_days = 30

[services.payments.alert]
condition = "error_rate(payments) > 0.1%"
notify = "pager"

[services.sessions]
port = 8004
replicas = 2
memory_mb = 256

[services.sessions.env]

[services.sessions.database]
url = "redis://sessions-db.shop.example"
capacity_mb = 1024
standby = false
backup_days = 0

[services.sessions.alert]
condition = "error_rate(sessions) > 1%"
notify = "chat"

[services.web]
port = 3000
replicas = 2
memory_mb = 256
public_url = "https://shop.example/"

[services.web.env]
API_URL = "http://api.shop.example:8000"

[services.web.alert]
condition = "error_rate(web) > 1%"
notify = "chat"
```

:::

## Changing one fact

The catalog becomes critical. In Stav that is one more field, in the block of the app or in a block of its own:

<!-- run: eval --path production -o toml shop.stav > before.toml -->

<!-- run: fmt --check shop.stav && cp shop.stav shop.orig -->

<!-- file: critical.stav -->

```stav
app catalog { critical = true }
```

<!-- run: fmt --check critical.stav && cat critical.stav >> shop.stav -->

The production file changes in four places:

<!-- run: eval --path production -o toml shop.stav > after.toml; diff -U0 before.toml after.toml | grep "^[-+][a-z]" -->

```diff
-replicas = 2
+replicas = 4
-standby = false
+standby = true
-condition = "error_rate(catalog) > 1%"
-notify = "chat"
+condition = "error_rate(catalog) > 0.1%"
+notify = "pager"
```

Staging gets a second replica as well. In TOML nothing says that these lines belong together, so a review has to notice the one that somebody forgot.

## Adding an app

A search service takes six lines:

<!-- file: search.stav -->

```stav
app search {
  port  = 8006
  path  = "/search"
  needs = [catalog]
  store = redis(memory_mb = 512)
}
```

<!-- run: fmt --check search.stav && cat shop.orig search.stav > shop.stav -->

They add 49 lines of TOML across the three files. These are the ones for staging:

<!-- run: eval --path staging.services.search -o toml shop.stav -->

```toml
port = 8006
replicas = 1
memory_mb = 256
public_url = "https://staging.shop.example/search"

[env]
CATALOG_URL = "http://catalog.staging.shop.example:8001"

[database]
url = "redis://search-db.staging.shop.example"
capacity_mb = 512
standby = false
backup_days = 0
```

## Making a mistake

This version of the search service has three mistakes in it:

<!-- file: search.stav -->

```stav
app search {
  port    = 8006
  size    = larg
  critcal = true
  store   = redis(memory_mb = "512")
}
```

<!-- run: fmt --check search.stav && cat shop.orig search.stav > shop.stav -->

The same mistakes in a TOML file are still valid TOML. The application finds them when it starts, or ignores the misspelled key and never tells you. `stav check` reports all three before anything runs, and an editor underlines them while you type:

<!-- run: check shop.stav -->

```text
error[E0302]: unknown name `larg`, which is not a variant of `Size`
   ┌─ shop.stav:56:13
   │
56 │   size    = larg
   │             ^^^^
   │
   = help: did you mean `large`?

error[E0302]: `App` has no field `critcal`
   ┌─ shop.stav:57:3
   │
57 │   critcal = true
   │   ^^^^^^^
   │
   = help: did you mean `critical`?

error[E0401]: expected `Int`, found `Str`
   ┌─ shop.stav:58:31
   │
58 │   store   = redis(memory_mb = "512")
   │                               ^^^^^
```

A name that refers to another app must exist:

<!-- file: search.stav -->

```stav
app search {
  port  = 8006
  needs = [catalogue]
}
```

<!-- run: fmt --check search.stav && cat shop.orig search.stav > shop.stav -->

<!-- run: eval shop.stav -->

```text
error[E0802]: `apps.search.needs` refers to `catalogue`, which is not a declared `app`
   ┌─ shop.stav:56:12
   │
56 │   needs = [catalogue]
   │            ^^^^^^^^^
   │
   = note: references to `App` name the blocks of `app`
   = help: did you mean `catalog`?
```

Rules can also cover the whole environment. Doubling the replicas of `orders` is a reasonable value on its own, but production does not have the memory for it:

<!-- file: orders.stav -->

```stav
production.services.orders.replicas = 8
```

<!-- run: fmt --check orders.stav && cat shop.orig orders.stav > shop.stav -->

<!-- run: eval shop.stav -->

```text
error[E0806]: a check of `Deployment` fails
   ┌─ shop.stav:8:37
   │
 8 │   production: platform.Deployment = platform.deploy(production, 20_480, self.apps)
   │                                     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   │                                     │
   │                                     the services need 26112 MB
   │
   ┌─ platform.stav:47:3
   │
47 │   check memory(self.services) <= self.limit_mb : "the services need #{memory(self.services)} MB"
   │   ---------------------------------------------------------------------------------------------- check declared here
```

No file is written with a wrong value in it, because a program with an error prints no value at all.

## Which one to use

| | TOML | Stav |
|---|---|---|
| Lines to maintain for this shop | 274 in three files | 53 for the apps and 123 for the rules |
| Lines for one more app | 49 in three files | 6 |
| Shared values between environments | copied | derived |
| A misspelled key | valid | an error with a suggestion |
| A reference to a missing app | valid | an error with a suggestion |
| A limit across several services | not expressible | a `check` |
| Read by the application | directly | as the TOML, JSON or YAML that Stav prints |

Use TOML alone when a person writes one file, for one place, and few values depend on each other. A schema and rules would only add work there. Stav pays off when the same facts appear more than once, when environments differ in a few places, or when a wrong value is expensive.

You do not have to decide up front. `stav import` turns an existing TOML file into a Stav program with the same value, as [moving a configuration](/guide/moving-configuration) shows, and the application keeps reading TOML either way.
