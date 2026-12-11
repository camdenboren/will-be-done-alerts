# will-be-done-alerts

A Cloudflare Worker that runs daily at a configurable local time, checks that date's
[will-be-done](https://github.com/will-be-done/will-be-done) daily list, and posts to
[ntfy](https://github.com/binwiederhier/ntfy) when tasks remain unfinished

It deploys two ways:

- **Local workerd** (primary): runs alongside the `will-be-done` server and `ntfy-sh`,
  with a user-provided `config.capnp`
- **Cloudflare Workers** (optional): `wrangler deploy` with the cron in
  `wrangler.toml`

## Layout

| Path                          | Purpose                                                                                                  |
| ----------------------------- | -------------------------------------------------------------------------------------------------------- |
| `src/lib.rs`                  | Worker: scheduled handler, DST gate, API check, ntfy                                                     |
| `config.capnp.example`        | Example local workerd config (modules, bindings, cron scheduler)                                         |
| `wrangler.toml`               | Remote Workers config: name, cron, vars                                                                  |
| `nix/package.nix`             | Nix build of the worker bundle; optional `configFile` argument installs a `config.capnp` into the output |
| `flake.nix`                   | Exposes `packages.default` for consumption as a flake input                                              |
| `.github/workflows/cicd.yaml` | CI: fmt, clippy, tests, worker-build dry run, Nix package and devShell checks                            |

The Worker queries:

```
GET {WBD_SERVER_URL}/api/v1/spaces/{WBD_SPACE_ID}/daily-lists/{YYYY-MM-DD}/items?state=todo
```

With `Authorization: Bearer {WBD_API_TOKEN}`, and only sends an ntfy
notification when the result is non-empty

## Schedule

Cron triggers are UTC-only, so the cron fires hourly (`0 * * * *`) and the
handler gates on local time: it proceeds when the clock in `TZ_NAME` (an IANA
time zone, default `America/Chicago`) reaches `SCHEDULE_HOUR` (default `21`).
Time zones and DST are resolved via `Intl`, so any zone works without editing
the cron. Granularity is one hour; other trigger hours log a skip

## Configuration

Required:

| Binding          | Kind   | Meaning                      |
| ---------------- | ------ | ---------------------------- |
| `WBD_SERVER_URL` | var    | will-be-done server base URL |
| `WBD_SPACE_ID`   | var    | will-be-done space id        |
| `NTFY_TOPIC`     | secret | ntfy topic to publish to     |
| `NTFY_URL`       | var    | ntfy base URL                |
| `WBD_API_TOKEN`  | secret | will-be-done API token       |

Optional (defaults in parentheses):

| Binding         | Kind | Meaning                                                    |
| --------------- | ---- | ---------------------------------------------------------- |
| `TZ_NAME`       | var  | IANA time zone for the schedule (`America/Chicago`)        |
| `SCHEDULE_HOUR` | var  | local hour (0-23) the check runs (`21`)                    |
| `NTFY_TITLE`    | var  | ntfy notification title (`Will-be-done: unfinished tasks`) |
| `NTFY_PRIORITY` | var  | ntfy priority 1-5 (`3`)                                    |
| `WBD_STATE`     | var  | item state to query (`todo`)                               |

Required bindings come from the process environment (the systemd service reads a
sops-nix `EnvironmentFile`); on Cloudflare, `[vars]` plus `wrangler secret put`.
Optional bindings only need declaring once set

## Local workerd deployment

`workerd serve` runs a capnp config directly; cron triggers are experimental, so
`--experimental` is required (see
[workerd's cron sample](https://github.com/cloudflare/workerd/tree/main/samples/cron))

This repo ships `config.capnp.example` as a starting point; deployments keep
their own copy. Nix users can override the flake package by passing `configFile`
to install the deployment's `config.capnp` into the build output:

```nix
# flake.nix input
will-be-done-alerts = {
  url = "github:camdenboren/will-be-done-alerts";
  inputs.nixpkgs.follows = "nixpkgs";
};

# service
let
  dataDir = "/var/lib/will-be-done-alerts";
  system = pkgs.stdenv.hostPlatform.system;
  package = inputs.will-be-done-alerts.packages.${system}.default.override {
    configFile = ./will-be-done-alerts.capnp;
  };
in
systemd.services.will-be-done-alerts.serviceConfig = {
  WorkingDirectory = dataDir;
  StateDirectory = "will-be-done-alerts";
  ExecStartPre = "${pkgs.coreutils}/bin/mkdir -p ${dataDir}/cron-storage";
  ExecStart = "${pkgs.workerd}/bin/workerd serve --experimental ${package}/config.capnp";
  EnvironmentFile = config.sops.secrets.will-be-done-alerts.path;
  ...
};
```

> [!NOTE]
> `workerd` is not yet available in nixpkgs, so you'll currently need to source it
> elsewhere. I personally maintain an unofficial derivation in my
> [Nix config](https://github.com/camdenboren/nixos/blob/main/common/drv/workerd/default.nix)
> for this purpose

The `cron` service in the config is workerd's bundled scheduler module: each
CRONS expression gets a Durable Object whose alarm runs the `main` service's
`scheduled()` handler at each occurrence; state lives in the `cron-storage`
disk (resolved relative to the working directory, or override with
`-d cron-storage=/path`)

The `EnvironmentFile` (ideally, provided by something like sops) carries the bindings as
`KEY=value` lines, e.g. on the media host:

```
WBD_SERVER_URL=http://127.0.0.1:3000
WBD_SPACE_ID=<space id>
NTFY_TOPIC=<topic>
NTFY_URL=https://ntfy.home.local
WBD_API_TOKEN=<token>
# optional:
# TZ_NAME=Europe/Berlin
# SCHEDULE_HOUR=9
# NTFY_TITLE=Tasks left
# NTFY_PRIORITY=4
# WBD_STATE=todo
```

## Cloudflare Workers deployment

```sh
nix develop   # optional - provides wrangler, worker-build, Rust with wasm32, and the
              # pinned wasm-bindgen/esbuild/binaryen worker-build needs
wrangler deploy
wrangler secret put WBD_API_TOKEN
wrangler secret put NTFY_TOPIC
```

Set real `WBD_SERVER_URL`, `WBD_SPACE_ID`, `NTFY_URL` in `wrangler.toml`
`[vars]` first. The cron appears under Settings → Triggers; logs via
`wrangler tail`

## Checks

```sh
cargo fmt --all --check
cargo clippy --all-targets --target wasm32-unknown-unknown -- -D warnings
cargo test
nix flake check
nix build
```

## Troubleshooting

- **`scheduled check failed: will-be-done API returned 401/403/404`**: the
  `WBD_API_TOKEN` is wrong, or `WBD_SERVER_URL`/`WBD_SPACE_ID` don't match.
- **`config error: …`**: a required binding is missing from the environment
  (local) or `[vars]`/secrets (Cloudflare)
- **No notification at the scheduled hour**: `wrangler tail` /
  `journalctl -u will-be-done-alerts`; an empty todo list is a silent no-op
  by design, and off-hours triggers log `skipped: …`. Errors from the
  scheduled handler (config, timezone, API, or ntfy failures) propagate, so
  workerd's cron scheduler retries the occurrence with exponential backoff
  before giving up; check its logs for repeated `cron … : <error>` entries
- **`scheduled check failed: … this client has no TLS configuration`**: an
  `https://` `WBD_SERVER_URL` or `NTFY_URL`, but the deployment's `config.capnp`
  `internet` network service has no `tlsOptions`. Add one, e.g.
  `tlsOptions = (trustBrowserCas = true)` for public CAs, or
  `trustedCertificates = [ embed "ca.crt" ]` for a private CA
- **`invalid TZ_NAME …`**: the `TZ_NAME` is not a known IANA zone (check the
  spelling, e.g. `America/Chicago` or `Europe/Berlin`)
- **workerd refuses the config**: cron triggers need `--experimental` and a
  workerd new enough to bundle `/workerd/cron.js`

## License

[GPLv3](COPYING)
