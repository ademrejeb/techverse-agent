---
name: ship
description: >
  Take the apps from localhost to a public URL at zero cost. Use when asked to
  deploy, publish, demo in prod, or choose hosting for any tree in this
  workspace. Covers the full Docker Compose suite and the single-app paths.
---

# Ship (free tier)

Goal: a public HTTPS URL the product can be *looked at*. Not throughput, not
SLA. Pick the track per goal.

## Track A — the whole suite on one free VM (recommended)

The suite is 7 long-running services plus Postgres, Redis and (for TechVerse) a
runner that executes Docker. Serverless hosts cannot run that faithfully.

- **Oracle Cloud Always Free**: Arm Ampere A1, currently **2 OCPU / 12 GB** (the
  old 4/24 allowance was cut in 2026), 200 GB block storage, 10 TB egress/month.
  Free forever, card required, capacity varies by region.
- Alternatives with a real free VM or generous trial: Google Cloud free e2-micro
  (x86, 1 GB — too small for the suite), AWS 12-month t2.micro (too small).
- On the VM: install Docker, clone the trees, run the existing Compose files,
  put **Caddy** in front for automatic HTTPS:

```caddyfile
basacore.example.com { reverse_proxy 127.0.0.1:3002 }
techverse.example.com { reverse_proxy 127.0.0.1:3000 }
fieldops.example.com  { reverse_proxy 127.0.0.1:3010 }
factory.example.com   { reverse_proxy 127.0.0.1:3100 }
lab.example.com       { reverse_proxy 127.0.0.1:5173 }
```

- Free DNS + TLS: Cloudflare (free plan, proxied) or DuckDNS for a hostname.
- If the VM has no public IPv4, **Cloudflare Tunnel** exposes it for free without
  opening ports.

Why this track: the SSO wiring, the suite launcher and the factory runner all
keep working because the ports and compose files stay the same. Only hostnames
change.

## Track B — per-app serverless (fastest single demo)

| Piece | Free option | Limits that bite |
| --- | --- | --- |
| Next.js apps (`basa/web`, `factory/apps/web`, TechVerse, FieldOps, Events) | Vercel Hobby | Non-commercial use; function duration; no Docker |
| FastAPI (`basa/backend`, `factory/services/api`) | Render free web service | 0.1 CPU / 512 MB, sleeps after 15 min, 750 h/month |
| Postgres | Neon free | 1 GB per project, 20 GB total, 100 CU-h/project |
| Redis (Basacore) | Upstash free | Request caps; use TLS URL |
| Supabase (Events 2027) | Supabase free | Pauses after inactivity |
| Static lab | Cloudflare Pages / Vercel | none that matter |
| Model backend (Factory) | Groq / Google AI Studio free keys | Rate limits; must be OpenAI-compatible |

Render's free Postgres **expires after 30 days** — use Neon for anything you
want to keep. Render also says free instances are not for production; treat the
URL as a demo.

## Order of operations

1. **Version control first.** Four trees have no git repo. `git init`, add a
   `.gitignore` (`.env*`, `.next/`, `node_modules/`, `target/`, `graphify-out/`,
   `*.db`, `.pytest_cache/`, `__pycache__/`, `.venv/`), commit, push to a private
   GitHub repo. No deploy without rollback.
2. **Secrets out of the repo.** Generate fresh `JWT_SECRET` and
   `PLATFORM_SECRETS_KEY` for prod (Fernet key loss makes stored provider
   credentials unreadable). Never reuse dev defaults.
3. **Static surfaces first**: Component Lab, then the Next.js frontends with a
   placeholder API. A page that loads proves the build pipeline.
4. **APIs next**: one Render service per FastAPI/NestJS app, Neon database,
   migrations on boot (Basacore and Factory already run Alembic at start).
5. **SSO last**: add each public origin as an OIDC redirect URI in Basacore
   (`https://<app>/api/auth/callback/basacore`), set `CORS_ORIGINS`,
   `WEB_ORIGIN`, `COOKIE_SECURE=true`.

## Gotchas that will cost an evening

- `API_ORIGIN` in the Factory web image is a **build-time** value. If the API URL
  changes, rebuild the web image.
- TechVerse web talks to `:3001`; the Go gateway is a separate service. Both need
  hosts, or the analysis pages fail silently.
- FieldOps reads `NEXTAUTH_URL`/`APP_URL`; a wrong port breaks the callback, not
  the page load.
- Free Node hosts sleep: first request after idle takes 30–60 s. Warm the apps
  before a demo.
- SQLite works for a single FieldOps replica only; set the Postgres adapter
  before deploying more than one.
- Do not expose pgAdmin, Ollama, or the runner port publicly.

## Definition of shipped

Public URL loads over HTTPS, login works with the seeded demo account, one real
read and one real write hit the database, and a cold start is documented. Put the
URLs and the exact env vars used into `.agent/STATE.md`.
