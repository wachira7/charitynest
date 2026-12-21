# CharityNest

Multitenant platform where religious organisations and NGOs register, track funding
from external funders and their own sources, and publish verifiable records on-chain.
AI assistance (with RAG over each organisation's own documents) comes later.

## Repository layout

| Folder       | What                                               | Stack                      | Phase |
|--------------|----------------------------------------------------|----------------------------|-------|
| `backend/`   | API, business logic, multitenancy, AI/RAG          | Rust, Axum, SQLx, Postgres | 1     |
| `contracts/` | Registry/anchoring and optional crypto vault       | Solidity, Foundry          | 1     |
| `frontend/`  | Web app (public org pages + dashboards)            | Next.js, TypeScript        | 2     |
| `infra/`     | CI/CD and AWS infrastructure                       | Docker, GitHub Actions, AWS| 3     |
| `mobile/`    | Mobile app                                         | React Native (Expo)        | 4     |
| `shared/`    | TS types and utils shared by frontend and mobile   | TypeScript                 |       |
| `docs/`      | API, contracts, deployment docs                    |                            |       |

Postgres is the source of truth for all funds; the blockchain is the audit layer.

## Quick start

```bash
docker compose up -d postgres mailpit
cd backend && cp .env.example .env && cargo run
# API docs: http://localhost:8080/docs     Email inbox: http://localhost:8025
```

Or everything in containers: `docker compose up --build`.

See each folder's README for details.
