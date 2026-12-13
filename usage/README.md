# Measuring distribution and usage

Run `./scripts/download-counts.py` from the repository root with GitHub CLI installed. It reads release asset download totals by version and installer format. The numbers include updates and repeat downloads, exclude checksums and source archives, and cannot tell you how many people use the app.

## Optional daily counts

The receiver is separate from pairing. Standard builds and Microsoft Store installations send no usage counts. No server or account is required to share input.

When built with `MAGICINPUT_USAGE=1`, **Privacy → Share daily usage count** is available and initially off. It is independent of update checks and licenses. A consenting computer with a connected peer makes at most one attempt per UTC day. The local `usage-day` file stores only the day number and survives restarts. A timeout may have reached the server, so there is no retry that day.

The request is an empty HTTPS POST to `usage.bullfighterstudio.com/v1/mac` or `/v1/windows`. The network provider can see the source IP. The Worker does not log requests or save addresses. D1 holds only the UTC date, platform and count. There are no device IDs, app events, license details, keystrokes, clipboard contents or screen data.

This measures **connected computers that opted in**, approximately. A pair may contribute two counts. The number cannot identify people or measure retention. Missed requests undercount. Anyone can simulate requests, so treat the totals as estimates.

## Local verification

Run `node --test usage/worker.test.mjs` with Node 22.13 or newer. To exercise the actual Worker, copy the example to the ignored local configuration and use Wrangler in the `usage` directory.

```sh
cp wrangler.toml.example wrangler.toml
wrangler d1 execute COUNTS --local --file=schema.sql
wrangler dev --local --ip 127.0.0.1 --port 8787
```

From another terminal in the same directory, send synthetic counts and read the aggregate table.

```sh
curl -q -fsS -X POST -A MagicInput http://127.0.0.1:8787/v1/mac
wrangler d1 execute COUNTS --local --command "SELECT day, platform, connected FROM daily ORDER BY day DESC, platform"
```

## Enabling a future build

Provision a separate D1 database, apply the schema, set the database binding in the ignored Wrangler configuration and deploy the Worker at the specified host. Check operational quotas, rate limits and provider log settings. Confirm the published privacy notice covers the opt-in before setting `MAGICINPUT_USAGE=1` at compile time. The release script never provisions or deploys infrastructure. No public endpoint exposes the totals.
