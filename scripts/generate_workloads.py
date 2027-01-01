#!/usr/bin/env python3
"""Generate realistic workload profiles using an LLM, output as workloads.json.

This is Part B of the "AI-generated test data" feature. It produces a JSON
catalog of plausible SaaS workloads (names, teams, tags, budgets, service mix)
that `costtorch-generate` can consume via `--catalog workloads.json`.

Compatibility rule: generated catalogs feed FOCUS Cost & Usage rows, so all
metadata must remain usable with FOCUS 1.0, 1.1, 1.2, 1.3, and 1.4. Do not add
invented billing columns; keep extra business context in tags/catalog fields.

## How it works

1. Calls an LLM (OpenAI-compatible API) to generate N workload profiles
2. Each profile has: name, team, environment, budget, utilization, service
   categories, tech stack, cost center
3. Outputs a JSON file with the right schema for costtorch-generate's --catalog flag

## Usage

    # Set your API key (OpenAI, OpenRouter, or any OpenAI-compatible endpoint)
    export OPENAI_API_KEY="sk-..."
    # Or use a custom base URL
    export OPENAI_BASE_URL="https://openrouter.ai/api/v1"
    export OPENAI_MODEL="anthropic/claude-sonnet-4"

    python3 scripts/generate_workloads.py --count 30 --output workloads.json

    # Then generate FOCUS data using the LLM-generated catalog:
    cargo run -p costtorch-generate -- cost-usage --catalog workloads.json ...

## Offline mode

If no API key is set, the script falls back to a built-in catalog of 20
realistic workload profiles — no LLM call needed. This is useful for CI,
air-gapped environments, or when you want deterministic output.
"""

import argparse
import json
import os
import sys
import urllib.request
import urllib.error

# ── Built-in fallback catalog (used when no API key is available) ──────
# These are hand-crafted realistic workloads that mimic what an LLM would
# generate. They cover common SaaS patterns: web APIs, ML pipelines, data
# warehouses, batch processing, auth services, payments, analytics, etc.

FALLBACK_WORKLOADS = [
    {"name_prefix": "payments-gateway", "team": "payments", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Database", "Storage"], "monthly_budget": 18000, "utilization": 0.92, "tech_stack": ["Go", "PostgreSQL", "Kubernetes"], "cost_center": "CC-201"},
    {"name_prefix": "checkout-api", "team": "payments", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Database"], "monthly_budget": 9500, "utilization": 0.88, "tech_stack": ["Node.js", "Redis", "DynamoDB"], "cost_center": "CC-201"},
    {"name_prefix": "fraud-detection", "team": "ml", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Analytics", "Database"], "monthly_budget": 28000, "utilization": 0.95, "tech_stack": ["Python", "Spark", "Scikit-learn"], "cost_center": "CC-304"},
    {"name_prefix": "recommendation-engine", "team": "ml", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Analytics"], "monthly_budget": 22000, "utilization": 0.90, "tech_stack": ["Python", "TensorFlow", "BigQuery"], "cost_center": "CC-304"},
    {"name_prefix": "ml-training-gpu", "team": "ml", "environment": "production", "workload_type": "Application", "service_categories": ["Compute"], "monthly_budget": 45000, "utilization": 0.78, "tech_stack": ["Python", "PyTorch", "CUDA"], "cost_center": "CC-304"},
    {"name_prefix": "customer-web", "team": "frontend", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Storage", "Database"], "monthly_budget": 7000, "utilization": 0.65, "tech_stack": ["Next.js", "Vercel", "Postgres"], "cost_center": "CC-102"},
    {"name_prefix": "admin-dashboard", "team": "frontend", "environment": "staging", "workload_type": "Application", "service_categories": ["Compute", "Database"], "monthly_budget": 3200, "utilization": 0.40, "tech_stack": ["React", "Node.js", "PostgreSQL"], "cost_center": "CC-102"},
    {"name_prefix": "data-warehouse-etl", "team": "data", "environment": "production", "workload_type": "Application", "service_categories": ["Analytics", "Storage", "Compute"], "monthly_budget": 35000, "utilization": 0.75, "tech_stack": ["dbt", "Snowflake", "Airflow"], "cost_center": "CC-405"},
    {"name_prefix": "streaming-pipeline", "team": "data", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Analytics"], "monthly_budget": 16000, "utilization": 0.82, "tech_stack": ["Kafka", "Flink", "S3"], "cost_center": "CC-405"},
    {"name_prefix": "analytics-reporting", "team": "data", "environment": "production", "workload_type": "Application", "service_categories": ["Analytics", "Compute"], "monthly_budget": 11000, "utilization": 0.55, "tech_stack": ["Metabase", "BigQuery", "Python"], "cost_center": "CC-405"},
    {"name_prefix": "auth-service", "team": "platform", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Database"], "monthly_budget": 5500, "utilization": 0.85, "tech_stack": ["Go", "Redis", "PostgreSQL"], "cost_center": "CC-501"},
    {"name_prefix": "api-gateway", "team": "platform", "environment": "production", "workload_type": "Application", "service_categories": ["Compute"], "monthly_budget": 4200, "utilization": 0.90, "tech_stack": ["Kong", "Kubernetes", "Envoy"], "cost_center": "CC-501"},
    {"name_prefix": "notification-service", "team": "platform", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Database"], "monthly_budget": 3800, "utilization": 0.60, "tech_stack": ["RabbitMQ", "Node.js", "MongoDB"], "cost_center": "CC-501"},
    {"name_prefix": "search-indexer", "team": "platform", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Storage"], "monthly_budget": 8500, "utilization": 0.70, "tech_stack": ["Elasticsearch", "Java", "S3"], "cost_center": "CC-501"},
    {"name_prefix": "infra-monitoring", "team": "sre", "environment": "production", "workload_type": "Platform", "service_categories": ["Management", "Storage"], "monthly_budget": 6500, "utilization": 0.95, "tech_stack": ["Prometheus", "Grafana", "Loki"], "cost_center": "CC-601"},
    {"name_prefix": "log-aggregation", "team": "sre", "environment": "production", "workload_type": "Platform", "service_categories": ["Storage", "Management"], "monthly_budget": 4800, "utilization": 0.88, "tech_stack": ["Fluentd", "Elasticsearch", "Kibana"], "cost_center": "CC-601"},
    {"name_prefix": "ci-runners", "team": "devops", "environment": "production", "workload_type": "Platform", "service_categories": ["Compute", "Storage"], "monthly_budget": 7500, "utilization": 0.50, "tech_stack": ["GitLab CI", "Docker", "Kubernetes"], "cost_center": "CC-602"},
    {"name_prefix": "artifact-registry", "team": "devops", "environment": "production", "workload_type": "Platform", "service_categories": ["Storage"], "monthly_budget": 2200, "utilization": 0.80, "tech_stack": ["Harbor", "S3", "NGINX"], "cost_center": "CC-602"},
    {"name_prefix": "mobile-bff", "team": "backend", "environment": "production", "workload_type": "Application", "service_categories": ["Compute", "Database"], "monthly_budget": 6800, "utilization": 0.72, "tech_stack": ["Kotlin", "Spring Boot", "PostgreSQL"], "cost_center": "CC-103"},
    {"name_prefix": "email-worker", "team": "backend", "environment": "staging", "workload_type": "Application", "service_categories": ["Compute", "Storage"], "monthly_budget": 1500, "utilization": 0.35, "tech_stack": ["Python", "Celery", "Redis"], "cost_center": "CC-103"},
    {"name_prefix": "dev-sandbox-jenkins", "team": "devops", "environment": "development", "workload_type": "Platform", "service_categories": ["Compute", "Database", "Storage"], "monthly_budget": 800, "utilization": 0.25, "tech_stack": ["Jenkins", "Docker", "MySQL"], "cost_center": "CC-602"},
    {"name_prefix": "qa-automation", "team": "sre", "environment": "development", "workload_type": "Platform", "service_categories": ["Compute"], "monthly_budget": 1200, "utilization": 0.30, "tech_stack": ["Selenium", "Playwright", "Kubernetes"], "cost_center": "CC-601"},
]


SYSTEM_PROMPT = """You are a cloud infrastructure expert. Generate realistic cloud workload profiles for a SaaS company. Each workload should represent a real application, pipeline, or platform service with:
- A descriptive name (kebab-case)
- The owning team
- Environment (production, staging, or development)
- Monthly cloud budget in USD (realistic for the workload type)
- Utilization factor (0.0-1.0, how much of provisioned capacity is typically used)
- Service categories it uses (from: Compute, Database, Storage, Analytics, Management, Networking)
- Tech stack (2-4 technologies)
- Cost center (format: CC-NNN)

These profiles feed a FOCUS synthetic data generator. The generated information MUST remain compatible with FOCUS 1.0, 1.1, 1.2, 1.3, and 1.4: use only the requested catalog fields, use standard service categories, and keep non-FOCUS business context as tag/catalog values instead of inventing billing columns.

Make these realistic — a fraud detection ML pipeline should cost more than a dev sandbox. Production environments should have higher utilization than development. Include a mix of streaming ingestion, payment processing, analytics and batch workloads for fictional organizations."""


USER_PROMPT_TEMPLATE = """Generate {count} diverse cloud workload profiles for a mid-to-large SaaS company.

The catalog will be mapped into FOCUS Cost & Usage rows. The generated information MUST be compatible with FOCUS 1.0, 1.1, 1.2, 1.3, and 1.4. Do not invent schema fields.

Return a JSON array (no markdown, no explanation — just valid JSON). Each object must have these exact keys:
{{
  "name_prefix": "descriptive-kebab-case-name",
  "team": "team-name",
  "environment": "production" | "staging" | "development",
  "workload_type": "Application" | "Platform",
  "service_categories": ["Compute", "Database", ...],
  "monthly_budget": 1500,
  "utilization": 0.75,
  "tech_stack": ["Tech1", "Tech2"],
  "cost_center": "CC-NNN"
}}

Include a mix of:
- Customer-facing applications (payments, search, recommendations, web)
- ML/AI workloads (training, inference, feature stores)
- Data infrastructure (ETL, warehouses, streaming)
- Platform services (auth, gateway, monitoring, CI/CD)
- Development/test workloads (sandboxes, QA environments)

Make sure each workload is realistic in its budget relative to its complexity. Generate exactly {count} workloads, all with unique name_prefixes."""


def call_llm(count: int, api_key: str, base_url: str, model: str) -> list[dict]:
    """Call an OpenAI-compatible LLM API to generate workload profiles."""
    url = f"{base_url.rstrip('/')}/chat/completions"
    payload = {
        "model": model,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": USER_PROMPT_TEMPLATE.format(count=count)},
        ],
        "temperature": 0.8,
        "max_tokens": 8000,
    }

    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {api_key}",
        },
        method="POST",
    )

    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            result = json.loads(resp.read().decode("utf-8"))
            content = result["choices"][0]["message"]["content"]
            # Strip markdown code fences if present
            content = content.strip()
            if content.startswith("```"):
                content = content.split("\n", 1)[1] if "\n" in content else content[3:]
                if content.endswith("```"):
                    content = content[:-3]
                content = content.strip()
            workloads = json.loads(content)
            if not isinstance(workloads, list):
                raise ValueError("Expected a JSON array")
            return workloads
    except urllib.error.URLError as e:
        print(f"⚠ LLM API call failed: {e}", file=sys.stderr)
        return []
    except (json.JSONDecodeError, KeyError, IndexError) as e:
        print(f"⚠ Failed to parse LLM response: {e}", file=sys.stderr)
        return []


def validate_workload(wl: dict) -> dict:
    """Validate and normalize a workload entry."""
    valid_categories = {"Compute", "Database", "Storage", "Analytics", "Management", "Networking"}
    return {
        "name_prefix": str(wl.get("name_prefix", "unnamed-workload"))[:60],
        "team": str(wl.get("team", "unknown"))[:30],
        "environment": wl.get("environment", "production") if wl.get("environment") in ("production", "staging", "development") else "production",
        "workload_type": wl.get("workload_type", "Application") if wl.get("workload_type") in ("Application", "Platform") else "Application",
        "service_categories": [c for c in wl.get("service_categories", ["Compute"]) if c in valid_categories] or ["Compute"],
        "monthly_budget": max(100, float(wl.get("monthly_budget", 5000))),
        "utilization": max(0.05, min(1.0, float(wl.get("utilization", 0.7)))),
        "tech_stack": wl.get("tech_stack", ["Unknown"])[:5] if isinstance(wl.get("tech_stack"), list) else ["Unknown"],
        "cost_center": str(wl.get("cost_center", "CC-000"))[:10],
    }


def main():
    parser = argparse.ArgumentParser(description="Generate LLM-driven workload catalog")
    parser.add_argument("--count", type=int, default=20, help="Number of workloads to generate")
    parser.add_argument("--output", "-o", default="workloads.json", help="Output JSON file path")
    parser.add_argument("--model", default=os.environ.get("OPENAI_MODEL", "gpt-4o-mini"), help="LLM model name")
    parser.add_argument("--base-url", default=os.environ.get("OPENAI_BASE_URL", "https://api.openai.com/v1"), help="API base URL")
    parser.add_argument("--fallback", action="store_true", help="Skip LLM, use built-in catalog only")
    args = parser.parse_args()

    api_key = os.environ.get("OPENAI_API_KEY", "")
    workloads = []

    if not args.fallback and api_key:
        print(f"Generating {args.count} workloads via {args.model}...", file=sys.stderr)
        raw = call_llm(args.count, api_key, args.base_url, args.model)
        if raw:
            workloads = [validate_workload(w) for w in raw[:args.count]]
            print(f"  ✓ LLM generated {len(workloads)} workloads", file=sys.stderr)
        else:
            print("  ⚠ LLM call failed, falling back to built-in catalog", file=sys.stderr)

    if not workloads:
        print(f"Using built-in fallback catalog ({len(FALLBACK_WORKLOADS)} workloads)", file=sys.stderr)
        workloads = [validate_workload(w) for w in FALLBACK_WORKLOADS[:args.count]]

    output = {
        "description": "FOCUS 1.0-1.4-compatible workload catalog for costtorch-generate. Generated by scripts/generate_workloads.py",
        "workloads": workloads,
    }

    with open(args.output, "w") as f:
        json.dump(output, f, indent=2)

    print(f"\n✓ {len(workloads)} workloads written to {args.output}", file=sys.stderr)
    print(f"\nUse with costtorch-generate:", file=sys.stderr)
    print(f"  cargo run -p costtorch-generate -- cost-usage --catalog {args.output} ...", file=sys.stderr)

    # Print a sample
    print(f"\nSample workloads:", file=sys.stderr)
    for w in workloads[:3]:
        print(f"  {w['name_prefix']:30s} team={w['team']:12s} env={w['environment']:12s} budget=${w['monthly_budget']:>8,.0f}  services={','.join(w['service_categories'])}", file=sys.stderr)


if __name__ == "__main__":
    main()
