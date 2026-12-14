# Infrastructure (phase 3)

Planned:

- **CI** (`.github/workflows/`): `cargo fmt --check`, `cargo clippy`, `cargo test`
  against a Postgres service container; `forge test`; frontend lint and build.
- **CD**: build the backend image, push to Amazon ECR, deploy to ECS Fargate.
- **AWS**: ECS Fargate (API), RDS for PostgreSQL (supports pgvector), S3 (documents),
  Secrets Manager (DB credentials, API keys). Defined as code in this folder.
