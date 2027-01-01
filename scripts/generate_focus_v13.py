#!/usr/bin/env python3
"""Generate deterministic synthetic FOCUS Cost and Usage CSV examples.

These synthetic fixtures use documented provider fields. They are not real
exports or evidence of provider conformance. See the bundled fixture README for
sources and deliberate additions to each provider's documented field coverage.

Every provider listed in the FOCUS data generator directory is available. Each
sample uses the column set of the latest FOCUS version the directory attributes
to that provider, so headers encode 1.0, 1.2, 1.3, or 1.4.

Usage: python3 scripts/generate_focus_v13.py --rows 2000 --output-dir data
"""

import argparse
import csv
from datetime import datetime, timedelta, timezone
from decimal import Decimal, ROUND_HALF_UP
import json
from pathlib import Path
import random
import sys
import uuid


BILLING_START = datetime(2026, 4, 1, tzinfo=timezone.utc)
BILLING_END = datetime(2026, 5, 1, tzinfo=timezone.utc)

DIRECTORY = "https://focus.finops.org/docs/implementation/get-started/get-started-with-focus-datasets/"

# slug: (directory name, latest FOCUS version supported, provider documentation)
PROVIDERS = {
    "pinecone": ("Pinecone", "1.4", "https://docs.pinecone.io/admin/billing/download-usage-report"),
    "ovhcloud": ("OVHcloud", "1.3", "https://docs.ovhcloud.com/en/guides/manage-and-operate/cost-center/export-billing-data-to-bucket"),
    "mongodb": ("MongoDB", "1.3", "https://www.mongodb.com/docs/atlas/billing/focus-report/"),
    "snowflake": ("Snowflake", "1.3", "https://docs.snowflake.com/en/sql-reference/billing/focus_cost_usage_v1_3"),
    "vercel": ("Vercel", "1.3", "https://vercel.com/docs/rest-api/billing/list-focus-billing-charges"),
    "databricks": ("Databricks", "1.3", "https://github.com/databricks-solutions/cloud-infra-costs/tree/main/focus"),
    "oracle": ("Oracle Cloud", "1.3", "https://docs.oracle.com/iaas/Content/Billing/Tasks/accessingusagereports.htm"),
    "aws": ("AWS", "1.2", "https://docs.aws.amazon.com/cur/latest/userguide/dataexports-create-standard.html"),
    "nebius": ("Nebius", "1.2", "https://docs.nebius.com/signup-billing/usage/export"),
    "azure": ("Microsoft", "1.2", "https://learn.microsoft.com/azure/cost-management-billing/costs/tutorial-export-acm-data"),
    "gcp": ("Google Cloud", "1.2", "https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery-focus-setup"),
    "grafana": ("Grafana Cloud", "1.2", "https://grafana.com/docs/grafana-cloud/cost-management-and-billing/focus/"),
    "ibm": ("IBM Cloud", "1.2", "https://cloud.ibm.com/docs/apis/enterprise-apis/resource-usage-reports#get-a-focus-report-for-an-enterprise"),
    "redis": ("Redis", "1.2", "https://redis.io/docs/latest/operate/rc/api/examples/generate-cost-report/"),
    "stackit": ("STACKIT", "1.2", "https://docs.stackit.cloud/platform/cost-and-billing/focus/"),
    "alibaba": ("Alibaba Cloud", "1.0", "https://www.alibabacloud.com/help/en/user-center/user-guide/export-alibaba-cloud-standard-billing-focus"),
    "tencent": ("Tencent Cloud", "1.0", "https://intl.cloud.tencent.com/document/product/555/67495"),
    "huawei": ("Huawei Cloud", "1.0", "https://support.huaweicloud.com/intl/en-us/usermanual-cost/costcenter_000002_03_07.html"),
    "cloudflare": ("Cloudflare", "1.0", "https://developers.cloudflare.com/api/resources/billing/"),
    "coreweave": ("CoreWeave", "1.0", "https://docs.coreweave.com/billing/focus-export-api"),
    "magalu": ("Magalu Cloud", "1.0", "https://docs.magalu.cloud/docs/finops/bss/billing-info/focus-invoice"),
}
DEFAULT_PROVIDERS = ("vercel", "databricks", "mongodb", "snowflake")

# The 65 FOCUS 1.3 Cost and Usage columns in alphabetical order, including the
# deprecated provider names. Optional/unsupported values stay empty; header
# presence is not conformance.
FOCUS_13_COLUMNS = """
AllocatedMethodId AllocatedMethodDetails AllocatedResourceId AllocatedResourceName
AllocatedTags AvailabilityZone BilledCost BillingAccountId BillingAccountName
BillingAccountType BillingCurrency BillingPeriodEnd BillingPeriodStart
CapacityReservationId CapacityReservationStatus ChargeCategory ChargeClass
ChargeDescription ChargeFrequency ChargePeriodEnd ChargePeriodStart
CommitmentDiscountCategory CommitmentDiscountId CommitmentDiscountName
CommitmentDiscountQuantity CommitmentDiscountStatus CommitmentDiscountType
CommitmentDiscountUnit ConsumedQuantity ConsumedUnit ContractApplied ContractedCost
ContractedUnitPrice EffectiveCost HostProviderName InvoiceId InvoiceIssuerName
ListCost ListUnitPrice PricingCategory PricingCurrency
PricingCurrencyContractedUnitPrice PricingCurrencyEffectiveCost
PricingCurrencyListUnitPrice PricingQuantity PricingUnit ProviderName PublisherName
RegionId RegionName ResourceId ResourceName ResourceType ServiceProviderName
ServiceCategory ServiceName ServiceSubcategory SkuId SkuMeter SkuPriceDetails
SkuPriceId SubAccountId SubAccountName SubAccountType Tags
""".split()

# Columns introduced after FOCUS 1.0, by version. Header-based version inference
# picks the newest introduced column, so older samples must omit every later one.
INTRODUCED = {
    "1.1": {
        "CapacityReservationId", "CapacityReservationStatus", "CommitmentDiscountQuantity",
        "CommitmentDiscountUnit", "ServiceSubcategory", "SkuMeter", "SkuPriceDetails",
    },
    "1.2": {
        "BillingAccountType", "SubAccountType", "PricingCurrency",
        "PricingCurrencyContractedUnitPrice", "PricingCurrencyEffectiveCost",
        "PricingCurrencyListUnitPrice", "InvoiceId",
    },
    "1.3": {
        "AllocatedMethodId", "AllocatedMethodDetails", "AllocatedResourceId",
        "AllocatedResourceName", "AllocatedTags", "HostProviderName", "ContractApplied",
        "ServiceProviderName",
    },
}
COLUMNS = {
    version: [column for column in FOCUS_13_COLUMNS
              if not any(column in later for later_version, later in INTRODUCED.items()
                         if later_version > version)]
    for version in ("1.0", "1.2", "1.3")
}
# FOCUS 1.4 replaces two deprecated names, so column count alone cannot
# distinguish it from 1.3. Keep the existing header order for older samples.
COLUMNS["1.4"] = sorted(
    (set(FOCUS_13_COLUMNS) - {"ProviderName", "PublisherName"})
    | {"CommitmentProgramEligibilityDetails", "InvoiceDetailId"}
)
assert [len(COLUMNS[version]) for version in ("1.0", "1.2", "1.3", "1.4")] == [43, 57, 65, 65]

CUSTOM_COLUMNS = {
    "pinecone": ["x_OrganizationId", "x_CloudId", "x_ProjectMetadata"],
    "vercel": [],
    "databricks": [],
    "mongodb": ["x_AtlasSku", "x_BilledDateEnd", "x_BilledDateStart", "x_PricingCurrencyRate", "x_SkuCategory"],
    "snowflake": ["x_UpdatedAt", "x_OrganizationName", "x_ServiceLevel"],
    "nebius": ["x_ProjectId", "x_TrialId", "x_ContractPriceId"],
    "stackit": ["x_ProjectId", "x_ProjectName"],
    "tencent": ["x_ComponentName", "x_ComponentType", "x_ExportTime", "x_OwnerAccountID"],
}

# Documented provider shapes: services (name, category, subcategory, unit, list
# price), regions (id, name), availability zones, participating entities, and
# the account types. Values are authored; see the fixture README.
SHAPES = {
    "ovhcloud": {
        "services": [("Public Cloud Instance", "Compute", "Virtual Machines", "Hours", "0.0400"),
                     ("Object Storage", "Storage", "Object Storage", "GB-Month", "0.0120"),
                     ("Managed Kubernetes Service", "Compute", "Kubernetes", "Hours", "0.0900")],
        "regions": [("GRA", "Gravelines"), ("SBG", "Strasbourg"), ("BHS", "Beauharnois"), ("DE", "Frankfurt")],
        "zones": ["GRA1", "GRA2"],
        "issuer": "OVHcloud SAS", "publisher": "OVHcloud", "host": "OVHcloud",
        "account_type": "Enterprise", "sub_type": "Project", "resource": "instance",
    },
    "oracle": {
        "services": [("Compute Instance", "Compute", "Virtual Machines", "Hours", "0.0850"),
                     ("Block Volume", "Storage", "Block Storage", "GB-Month", "0.0255"),
                     ("Object Storage", "Storage", "Object Storage", "GB-Month", "0.0255"),
                     ("Autonomous Database", "Database", "Managed Database", "OCPU-Hours", "0.3300")],
        "regions": [("us-ashburn-1", "Ashburn"), ("eu-frankfurt-1", "Frankfurt"),
                    ("uk-london-1", "London"), ("ap-sydney-1", "Sydney")],
        "region_keys": {"us-ashburn-1": "iad", "eu-frankfurt-1": "fra", "uk-london-1": "lhr", "ap-sydney-1": "syd"},
        "zones": ["AD-1", "AD-2"],
        "issuer": "Oracle America, Inc.", "publisher": "Oracle", "host": "Oracle Cloud",
        "account_type": "Enterprise", "sub_type": "Compartment", "resource": "instance",
    },
    "aws": {
        "services": [("Amazon EC2", "Compute", "Compute Instance", "Hours", "0.0960"),
                     ("Amazon S3", "Storage", "Object Storage", "GB-Month", "0.0230"),
                     ("Amazon EBS", "Storage", "Block Storage", "GB-Month", "0.0800"),
                     ("Amazon RDS", "Database", "Managed Database", "Hours", "0.1950")],
        "regions": [("us-east-1", "US East (N. Virginia)"), ("us-west-2", "US West (Oregon)"),
                    ("eu-west-1", "EU (Ireland)"), ("ap-southeast-1", "Asia Pacific (Singapore)")],
        "zones": ["us-east-1a", "us-east-1b"],
        "issuer": "Amazon Web Services, Inc.", "publisher": "Amazon Web Services, Inc.", "host": "AWS",
        "account_type": "Enterprise", "sub_type": "Account", "resource": "instance",
    },
    "nebius": {
        "services": [("Virtual Machines", "Compute", "Compute Instance", "GPU-Hours", "2.4500"),
                     ("Object Storage", "Storage", "Object Storage", "GB-Month", "0.0140"),
                     ("Managed Service for Kubernetes", "Compute", "Kubernetes", "Hours", "0.0700")],
        "regions": [("eu-north1", "Finland")],
        "zones": ["eu-north1-a"],
        "issuer": "Nebius B.V.", "publisher": "Nebius", "host": "Nebius",
        "account_type": "Enterprise", "sub_type": "Project", "resource": "instance",
    },
    "azure": {
        "services": [("Virtual Machines", "Compute", "Compute Instance", "Hours", "0.1920"),
                     ("Storage Accounts", "Storage", "Object Storage", "GB-Month", "0.0180"),
                     ("Azure SQL Database", "Database", "Managed Database", "vCore-Hours", "0.5040"),
                     ("Azure Kubernetes Service", "Compute", "Kubernetes", "Hours", "0.1000")],
        "regions": [("eastus", "East US"), ("westeurope", "West Europe"),
                    ("southeastasia", "Southeast Asia"), ("northeurope", "North Europe")],
        "zones": ["1", "2"],
        "issuer": "Microsoft Corporation", "publisher": "Microsoft", "host": "Microsoft Azure",
        "account_type": "Enterprise", "sub_type": "Subscription", "resource": "virtualMachines",
    },
    "gcp": {
        "services": [("Compute Engine", "Compute", "Compute Instance", "Hours", "0.0971"),
                     ("Cloud Storage", "Storage", "Object Storage", "GiB-Month", "0.0200"),
                     ("Cloud SQL", "Database", "Managed Database", "Hours", "0.0900"),
                     ("BigQuery", "Analytics", "Data Warehousing", "TiB", "6.2500")],
        "regions": [("us-central1", "us-central1 (Iowa)"), ("europe-west1", "europe-west1 (Belgium)"),
                    ("asia-southeast1", "asia-southeast1 (Singapore)"), ("us-east1", "us-east1 (South Carolina)")],
        "zones": ["us-central1-a", "us-central1-b"],
        "issuer": "Google LLC", "publisher": "Google LLC", "host": "Google Cloud",
        "account_type": "Enterprise", "sub_type": "Project", "resource": "instances",
    },
    "grafana": {
        "services": [("Grafana Cloud Metrics", "Management", "Monitoring", "Active Series", "0.0000060"),
                     ("Grafana Loki", "Management", "Monitoring", "GB", "0.4500"),
                     ("Grafana Cloud Alerts", "Management", "Monitoring", "Checks", "0.0000015")],
        "regions": [("us-east-1", "US East (N. Virginia)"), ("eu-west-1", "EU (Ireland)"),
                    ("ap-southeast-2", "AP (Sydney)")],
        "zones": [],
        "issuer": "Grafana Labs, Inc.", "publisher": "Grafana Labs", "host": "Grafana Cloud",
        "account_type": "Enterprise", "sub_type": "Project", "resource": "stack",
    },
    "ibm": {
        "services": [("Virtual Servers", "Compute", "Compute Instance", "Hours", "0.1300"),
                     ("Cloud Object Storage", "Storage", "Object Storage", "GB-Month", "0.0210"),
                     ("Databases for PostgreSQL", "Database", "Managed Database", "Hours", "0.3800"),
                     ("Code Engine", "Compute", "Serverless Compute", "vCPU-Hours", "0.0225")],
        "regions": [("us-south", "Dallas"), ("eu-de", "Frankfurt"), ("jp-tok", "Tokyo"), ("eu-gb", "London")],
        "zones": ["us-south-1", "us-south-2"],
        "issuer": "IBM Corporation", "publisher": "IBM", "host": "IBM Cloud",
        "account_type": "Enterprise", "sub_type": "ResourceGroup", "resource": "server",
    },
    "redis": {
        # Documented: ServiceCategory is always Databases, subcategory always Caching.
        "services": [("Redis Cloud Pro", "Databases", "Caching", "Hours", "0.3600"),
                     ("Redis Cloud Essentials", "Databases", "Caching", "GB-Hours", "0.0004200")],
        "regions": [("us-east-1-1", "US East (Virginia)"), ("eu-west-1-1", "EU (Ireland)"),
                    ("ap-southeast-1-1", "AP (Singapore)")],
        "zones": [],
        "issuer": "Redis Ltd.", "publisher": "Redis", "host": "Redis",
        "account_type": "Enterprise", "sub_type": "Subscription", "resource": "database",
    },
    "stackit": {
        "services": [("STACKIT Compute", "Compute", "Virtual Machines", "Hours", "0.0620"),
                     ("STACKIT Object Storage", "Storage", "Object Storage", "GB-Month", "0.0145"),
                     ("STACKIT Kubernetes Engine", "Compute", "Kubernetes", "Hours", "0.0850")],
        "regions": [("eu01", "Germany")],
        "zones": ["eu01-1", "eu01-2"],
        "issuer": "STACKIT GmbH", "publisher": "STACKIT", "host": "STACKIT",
        "account_type": "Enterprise", "sub_type": "Project", "resource": "server",
    },
    "alibaba": {
        "services": [("Elastic Compute Service", "Compute", None, "Hours", "0.0720"),
                     ("Object Storage Service", "Storage", None, "GB-Month", "0.0180"),
                     ("ApsaraDB RDS", "Database", None, "Hours", "0.2200"),
                     ("Function Compute", "Compute", None, "GB-Seconds", "0.0000167")],
        "regions": [("cn-hangzhou", "China (Hangzhou)"), ("ap-southeast-1", "Singapore"),
                    ("eu-central-1", "Germany (Frankfurt)"), ("us-west-1", "US (Silicon Valley)")],
        "zones": ["cn-hangzhou-a", "cn-hangzhou-b"],
        "issuer": "Alibaba Cloud (Singapore) Private Limited", "publisher": "Alibaba Cloud", "host": "Alibaba Cloud",
        "account_type": "Enterprise", "sub_type": "Account", "resource": "instance",
    },
    "tencent": {
        "services": [("Cloud Virtual Machine", "Compute", None, "Hours", "0.0550"),
                     ("Cloud Object Storage", "Storage", None, "GB-Month", "0.0150"),
                     ("TencentDB for MySQL", "Database", None, "Hours", "0.1800"),
                     ("Cloud Load Balancer", "Networking", None, "Hours", "0.0200")],
        "regions": [("ap-singapore", "Singapore"), ("ap-hongkong", "Hong Kong (China)"),
                    ("eu-frankfurt", "Frankfurt"), ("na-siliconvalley", "Silicon Valley")],
        "zones": ["ap-singapore-1", "ap-singapore-2"],
        "issuer": "Tencent Cloud International Pte. Ltd.", "publisher": "Tencent Cloud", "host": "Tencent Cloud",
        "account_type": "Enterprise", "sub_type": "Account", "resource": "instance",
        "components": {"Cloud Virtual Machine": ("CVM", "Compute"), "Cloud Object Storage": ("COS", "Storage"),
                       "TencentDB for MySQL": ("MySQL", "Database"), "Cloud Load Balancer": ("CLB", "Network")},
    },
    "huawei": {
        # Documented: PricingUnit, SkuPriceId, and PublisherName are empty.
        "services": [("ECS", "Computing", None, "Hours", "0.0680"),
                     ("OBS", "Storage", None, "GB-Month", "0.0170"),
                     ("RDS", "Databases", None, "Hours", "0.2100")],
        "regions": [("cn-north-4", "Beijing 4"), ("ap-southeast-1", "Singapore"), ("af-south-1", "Johannesburg")],
        "zones": ["cn-north-4a", "cn-north-4b"],
        "issuer": "Huawei Technologies Co., Ltd.", "publisher": "", "host": "Huawei Cloud",
        "account_type": "Enterprise", "sub_type": "Account", "resource": "server",
        "empty": ["PricingUnit", "SkuPriceId"],
    },
    "cloudflare": {
        "services": [("Workers", "Compute", None, "Requests", "0.00000030"),
                     ("Content Delivery Network", "Networking", None, "GB", "0.0450"),
                     ("R2", "Storage", None, "GB-Month", "0.0150"),
                     ("DDoS Protection", "Security", None, "Hours", "0.0900")],
        "regions": [("", "Global")],
        "zones": [],
        "issuer": "Cloudflare, Inc.", "publisher": "Cloudflare", "host": "Cloudflare",
        "account_type": "Enterprise", "sub_type": "Account", "resource": "zone",
    },
    "coreweave": {
        # Documented preview: hourly usage for CoreWeave Kubernetes Service in
        # GPU-hours, GiB-hours, and IP-hours; ChargeClass, ChargeDescription,
        # and ResourceType are null and rows are aggregated, not per resource.
        "services": [("CoreWeave Kubernetes Service", "Compute", None, "GPU-Hours", "2.9800"),
                     ("Object Storage", "Storage", None, "GiB-Hours", "0.0000600"),
                     ("Managed Networking", "Networking", None, "IP-Hours", "0.0050")],
        "regions": [("US-EAST-01", "US East 01"), ("EU-WEST-01", "EU West 01")],
        "zones": ["US-EAST-01A", "EU-WEST-01A"],
        "issuer": "CoreWeave, Inc.", "publisher": "CoreWeave", "host": "CoreWeave",
        "account_type": "Enterprise", "sub_type": "Account", "resource": None,
        "empty": ["ChargeClass", "ChargeDescription", "ResourceType", "ResourceId", "ResourceName"],
    },
    "magalu": {
        "services": [("Virtual Machines", "Compute", None, "Hours", "0.246561645"),
                     ("Block Storage", "Storage", None, "GB-Month", "0.1285")],
        "regions": [("", "br-se1")],
        "zones": ["br-se1-a", "br-se1-b"],
        "issuer": "Magalu Cloud LTDA", "publisher": "Magalu Cloud LTDA", "host": "Magalu Cloud",
        "account_type": "Enterprise", "sub_type": "", "resource": "resource",
        # The FOCUS glossary marks these dimensions as not yet available.
        "empty": ["SkuPriceId", "SubAccountId", "SubAccountName", "ResourceName", "ResourceType", "Tags"],
    },
}


def timestamp(value):
    return value.strftime("%Y-%m-%dT%H:%M:%SZ")


def json_object(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def stable_hex(provider, row_id, salt=""):
    """UUID5 depends only on explicit sample identity, never process entropy."""
    return uuid.uuid5(uuid.NAMESPACE_URL, f"costtorch:synthetic:{provider}:{salt}:{row_id}").hex


def common_row(provider, row_id):
    """Explicit synthetic scope; never infer missing identity in real exports."""
    names = {slug: spec[0] for slug, spec in PROVIDERS.items()}
    start = BILLING_START + timedelta(days=(row_id - 1) % 30)
    row = dict.fromkeys(FOCUS_13_COLUMNS, "")
    row.update({
        "BillingAccountId": f"synthetic-{provider}-account",
        "BillingAccountName": f"Synthetic {names[provider]} account",
        "BillingCurrency": "USD",
        "BillingPeriodStart": timestamp(BILLING_START),
        "BillingPeriodEnd": timestamp(BILLING_END),
        "ChargePeriodStart": timestamp(start),
        "ChargePeriodEnd": timestamp(start + timedelta(days=1)),
        "ChargeCategory": "Usage",
        "ChargeFrequency": "Usage-Based",
        "ServiceProviderName": names[provider],
        "ProviderName": names[provider],
        "PublisherName": names[provider],
        "InvoiceIssuerName": names[provider],
        "PricingCategory": "Standard",
        "SubAccountId": f"synthetic-{provider}-project-{(row_id - 1) % 2 + 1}",
        "SubAccountName": "Synthetic production" if row_id % 2 else "Synthetic development",
        "Tags": json_object({"env": "prod" if row_id % 2 else "dev", "source": "synthetic"}),
    })
    return row


def set_costs(row, quantity, list_price, contracted_price):
    """All quantities/prices originate as Decimal strings or scaled integers."""
    row.update({
        "ConsumedQuantity": str(quantity),
        "PricingQuantity": str(quantity),
        "ListUnitPrice": str(list_price),
        "ContractedUnitPrice": str(contracted_price),
        "ListCost": str(quantity * list_price),
        "ContractedCost": str(quantity * contracted_price),
        "EffectiveCost": str(quantity * contracted_price),
        "BilledCost": str(quantity * contracted_price),
    })


def generated_costs(row, rng):
    quantity = Decimal(rng.randint(1000, 1000000)) / Decimal(10000)
    list_price = Decimal(rng.randint(100, 500000)) / Decimal(100000)
    set_costs(row, quantity, list_price, list_price)


def generate_pinecone_row(row_id, rng):
    row = common_row("pinecone", row_id)
    # Whole index operations at synthetic sub-cent rates, without rounding to cents.
    if row_id % 2:
        meter, price = "read_units", Decimal("0.0000159876543210987654")
    else:
        meter, price = "write_units", Decimal("0.0000041234567890123456")
    set_costs(row, Decimal(rng.randint(100000, 5000000)), price, price * Decimal("0.8"))
    row.update({
        "BillingAccountType": "Organization", "SubAccountType": "Project",
        "ServiceName": "Database", "ServiceCategory": "Databases", "ServiceSubcategory": "NoSQL Databases",
        "HostProviderName": "AWS", "RegionId": "us-east-1", "RegionName": "us-east-1",
        "ResourceType": "index", "ResourceId": f"synthetic-pinecone-index-{row_id}",
        "ResourceName": f"synthetic-search-{row_id}",
        "SkuId": f"serverless_{meter}", "SkuMeter": meter, "SkuPriceId": f"synthetic-{meter}-rate",
        "ChargeDescription": f"Synthetic serverless {meter.replace('_', ' ')}",
        "ConsumedUnit": "Units", "PricingUnit": "Units",
        "InvoiceId": "synthetic-pinecone-invoice-202604",
        # Deliberate 1.4 coverage beyond the provider's published sample.
        "InvoiceDetailId": f"synthetic-pinecone-detail-{row_id}",
        "x_OrganizationId": "synthetic-pinecone-org", "x_CloudId": "AWS",
        "x_ProjectMetadata": json_object({"team": "search"}),
    })
    return row


def generate_vercel_row(row_id, rng):
    row = common_row("vercel", row_id)
    services = [("Vercel Functions", "Compute", "GB-sec"), ("Vercel Blob", "Storage", "GB"), ("Vercel AI Gateway", "AI and Machine Learning", "tokens")]
    service, category, unit = services[(row_id - 1) % len(services)]
    generated_costs(row, rng)
    row.update({
        "ServiceName": service, "ServiceCategory": category,
        "ChargeDescription": f"Synthetic {service} usage", "SkuId": f"synthetic-vercel-{row_id}",
        "ConsumedUnit": unit, "PricingUnit": unit, "PricingCurrency": "USD",
        "RegionId": "iad1", "RegionName": "US East (Washington DC)",
    })
    return row


def generate_databricks_row(row_id, rng):
    row = common_row("databricks", row_id)
    services = [("ALL_PURPOSE", "Compute", "Virtual Machines", "Cluster"), ("JOBS", "Analytics", "Data Processing", "Job"), ("SQL", "Databases", "Data Warehouses", "SQL Warehouse")]
    service, category, subcategory, resource_type = services[(row_id - 1) % len(services)]
    generated_costs(row, rng)
    identifier = stable_hex("databricks", row_id)
    row.update({
        "ServiceName": service, "ServiceCategory": category, "ServiceSubcategory": subcategory,
        "ChargeDescription": f"Synthetic {service} usage", "ConsumedUnit": "DBU", "PricingUnit": "DBU",
        "HostProviderName": "Amazon Web Services", "RegionId": "us-east-1", "RegionName": "US East (N. Virginia)",
        "ResourceId": f"synthetic-dbx-{identifier}", "ResourceName": f"synthetic-{resource_type}-{row_id}", "ResourceType": resource_type,
        "SubAccountType": "Workspace", "SkuId": f"synthetic-{service}", "SkuPriceId": f"synthetic-{service}",
        "SkuMeter": "COMPUTE_TIME", "SkuPriceDetails": json_object({"x_photon_enabled": "true"}),
        "PricingCurrency": "USD", "PricingCurrencyContractedUnitPrice": row["ContractedUnitPrice"],
        "PricingCurrencyListUnitPrice": row["ListUnitPrice"], "PricingCurrencyEffectiveCost": row["EffectiveCost"],
    })
    return row


def generate_mongodb_row(row_id, _rng):
    row = common_row("mongodb", row_id)
    quantity = Decimal(24)
    # Synthetic ACU exchange rate, not a current MongoDB price or contract term.
    rate = Decimal("0.8")
    pricing_cost = Decimal(30)
    set_costs(row, quantity, Decimal("1.25"), Decimal("1.00"))
    credit_type = ("Prepaid", "Promotional", "Elastic", "Prepaid")[(row_id - 1) % 4]
    row.update({
        "ServiceName": "MongoDB Atlas", "ServiceCategory": "Databases",
        "ChargeDescription": "Synthetic Atlas cluster usage", "ConsumedUnit": "Hours", "PricingUnit": "Hours",
        "HostProviderName": "AWS", "RegionId": "us-east-1", "RegionName": "N. Virginia",
        "ResourceName": f"synthetic-atlas-cluster-{row_id}", "SubAccountType": "Project",
        "SkuId": "synthetic-atlas-M30", "SkuMeter": "compute time", "SkuPriceId": "synthetic-atlas-M30-rate",
        "SkuPriceDetails": json_object({"x_InstanceSize": "M30"}),
        "PricingCurrency": "Atlas Credits", "PricingCurrencyContractedUnitPrice": "1.25",
        "PricingCurrencyListUnitPrice": "1.5625", "PricingCurrencyEffectiveCost": str(pricing_cost),
        "ContractApplied": json_object({"Elements": [{
            "ContractId": "synthetic-atlas-contract", "ContractCommitmentId": f"synthetic-atlas-{credit_type.lower()}",
            "ContractCommitmentAppliedCost": int(pricing_cost * rate),
            "ContractCommitmentAppliedQuantity": None, "ContractCommitmentAppliedUnit": None,
            "x_CreditType": credit_type,
        }]}),
        "x_AtlasSku": "synthetic-ATLAS_M30", "x_BilledDateStart": row["ChargePeriodStart"],
        "x_BilledDateEnd": row["ChargePeriodEnd"], "x_PricingCurrencyRate": str(rate), "x_SkuCategory": "Clusters",
    })
    return row


def generate_snowflake_row(row_id, _rng):
    row = common_row("snowflake", row_id)
    is_storage = row_id % 2 == 0
    is_correction = row_id % 4 == 0
    quantity = Decimal("0.333") if is_storage else Decimal("10.123")
    if is_correction:
        quantity = -quantity
    set_costs(row, quantity, Decimal("3.00"), Decimal("2.00"))
    rounded = Decimal(row["ContractedCost"]).quantize(Decimal("0.01"), rounding=ROUND_HALF_UP)
    row.update({
        "BilledCost": str(rounded), "EffectiveCost": str(rounded),
        "ChargeClass": "Correction" if is_correction else "",
        "ServiceName": "STORAGE" if is_storage else "WAREHOUSE_METERING",
        "ServiceCategory": "Storage" if is_storage else "Compute",
        "ChargeDescription": "Synthetic storage correction" if is_correction else "Synthetic capacity usage",
        "ConsumedQuantity": str(quantity * 30) if is_storage else str(quantity),
        "ConsumedUnit": "TiB-Days" if is_storage else "Credits",
        "PricingUnit": "TiB-Months" if is_storage else "Credits",
        "HostProviderName": "Aws", "RegionId": "AWS_US_WEST_2", "RegionName": "AWS_US_WEST_2",
        "SubAccountType": "Regular",
        "ContractApplied": json_object({"Elements": [{
            "ContractId": "synthetic-snowflake-contract", "ContractCommitmentId": "synthetic-snowflake-capacity",
            "ContractCommitmentAppliedCost": None, "ContractCommitmentAppliedQuantity": None,
            "ContractCommitmentAppliedUnit": None, "x_BalanceSource": "capacity", "x_ContractCommitCostBalance": 1000,
        }]}),
        "x_UpdatedAt": "2026-05-02T00:00:00Z", "x_OrganizationName": "synthetic-snowflake-org", "x_ServiceLevel": "Enterprise",
    })
    # The provider documents unpopulated SKU/resource/commitment discount fields;
    # their empty values must not become invented analytical capability.
    row["Tags"] = ""
    return row


def resource_id(provider, shape, row_id, region_id, service_name):
    """Provider-flavored resource identifiers built from stable synthetic parts."""
    kind = shape["resource"]
    if kind is None:
        return ""
    identifier = stable_hex(provider, row_id, region_id)
    account = f"synthetic-{provider}-account"
    if provider == "aws":
        service_codes = {"Amazon EC2": "ec2", "Amazon S3": "s3", "Amazon EBS": "ebs", "Amazon RDS": "rds"}
        return f"arn:aws:{service_codes[service_name]}:{region_id}:{account}:{kind}/{identifier[:12]}"
    if provider == "azure":
        return (f"/subscriptions/{account}/resourceGroups/rg-synthetic/providers/"
                f"Microsoft.Compute/{kind}/vm-{identifier[:12]}")
    if provider == "gcp":
        zone = shape["zones"][row_id % len(shape["zones"])] if shape["zones"] else region_id
        return f"//compute.googleapis.com/projects/{account}/zones/{zone}/{kind}/instance-{identifier[:12]}"
    if provider == "oracle":
        region_key = shape["region_keys"][region_id]
        ocid_kinds = {"Compute Instance": "instance", "Block Volume": "volume", "Object Storage": "bucket",
                      "Autonomous Database": "autonomousdatabase"}
        return f"ocid1.{ocid_kinds[service_name]}.oc1.{region_key}.{identifier[:44]}"
    if provider == "ibm":
        return f"crn:v1:bluemix:public:is.{kind}:{region_id}:a/{identifier[:32]}::{kind}-{identifier[:8]}::"
    if provider == "alibaba":
        return f"acs:ecs:{region_id}:{account}:{kind}/i-{identifier[:16]}"
    if provider == "tencent":
        return f"qcs::cvm:{region_id}:uin/100000000001:{kind}/ins-{identifier[:12]}"
    if provider == "cloudflare":
        return f"synthetic-cloudflare-zone-{(row_id - 1) % 2 + 1}"
    if provider == "redis":
        return f"synthetic-redis-database-{(row_id - 1) % 3 + 1}"
    if provider == "grafana":
        return f"synthetic-grafana-stack-{(row_id - 1) % 2 + 1}"
    return f"synthetic-{provider}-{kind}-{identifier[:12]}"


def generate_cloud_row(provider, row_id, rng):
    """Shared shape for infrastructure providers without a bespoke generator."""
    shape = SHAPES[provider]
    row = common_row(provider, row_id)
    services, regions = shape["services"], shape["regions"]
    service_name, category, subcategory, unit, list_price = services[(row_id - 1) % len(services)]
    region_id, region_name = regions[((row_id - 1) // len(services)) % len(regions)]
    set_costs(row, Decimal(rng.randint(1000, 1000000)) / Decimal(10000), Decimal(list_price), Decimal(list_price) * Decimal("0.9"))
    row.update({
        "ServiceName": service_name, "ServiceCategory": category, "ServiceSubcategory": subcategory or "",
        "ChargeDescription": f"Synthetic {service_name} usage", "ConsumedUnit": unit, "PricingUnit": unit,
        "SkuId": f"synthetic-{provider}-{(row_id - 1) % len(services) + 1}", "SkuPriceId": f"synthetic-{provider}-rate-{(row_id - 1) % len(services) + 1}",
        "RegionId": region_id, "RegionName": region_name,
        "AvailabilityZone": shape["zones"][row_id % len(shape["zones"])] if shape["zones"] and category == "Compute" else "",
        "HostProviderName": shape["host"], "InvoiceIssuerName": shape["issuer"], "PublisherName": shape["publisher"],
        "BillingAccountType": shape["account_type"], "SubAccountType": shape["sub_type"],
        "InvoiceId": f"synthetic-{provider}-invoice-202604",
        "PricingCurrency": "USD", "PricingCurrencyContractedUnitPrice": row["ContractedUnitPrice"],
        "PricingCurrencyListUnitPrice": row["ListUnitPrice"], "PricingCurrencyEffectiveCost": row["EffectiveCost"],
    })
    identifier = resource_id(provider, shape, row_id, region_id, service_name)
    if identifier:
        row["ResourceId"] = identifier
        row["ResourceName"] = f"synthetic-{service_name.lower().replace(' ', '-')}-{row_id}"
        row["ResourceType"] = shape["resource"]
    if provider == "magalu":
        row.update({"BillingCurrency": "BRL", "PricingCategory": "On-Demand"})
    if provider == "redis":
        row["SubAccountId"] = f"synthetic-redis-subscription-{(row_id - 1) % 2 + 1}"
        row["SubAccountName"] = "Synthetic Pro subscription" if (row_id - 1) % 2 == 0 else "Synthetic Essentials subscription"
    if provider == "nebius":
        row.update({"x_ProjectId": f"synthetic-nebius-project-{(row_id - 1) % 2 + 1}",
                    "x_TrialId": "synthetic-nebius-trial-1" if row_id % 4 == 0 else "",
                    "x_ContractPriceId": f"synthetic-nebius-price-{(row_id - 1) % len(services) + 1}"})
    if provider == "stackit":
        row.update({"x_ProjectId": f"synthetic-stackit-project-{(row_id - 1) % 2 + 1}",
                    "x_ProjectName": row["SubAccountName"]})
    if provider == "tencent":
        component, component_type = shape["components"][service_name]
        row.update({"x_ComponentName": component, "x_ComponentType": component_type,
                    "x_ExportTime": "2026-05-02T00:00:00Z", "x_OwnerAccountID": "100000000001"})
    for column in shape.get("empty", []):
        row[column] = ""
    return row


GENERATORS = {
    "pinecone": generate_pinecone_row,
    "vercel": generate_vercel_row, "databricks": generate_databricks_row,
    "mongodb": generate_mongodb_row, "snowflake": generate_snowflake_row,
}


def row_generator(provider):
    """Bind the bespoke generator, or the shared shape with its provider."""
    if provider in GENERATORS:
        return GENERATORS[provider]
    return lambda row_id, rng: generate_cloud_row(provider, row_id, rng)


def positive_count(value):
    count = int(value)
    if count < 1:
        raise argparse.ArgumentTypeError("row count must be positive")
    return count


def sample_name(provider):
    return f"focus_v{PROVIDERS[provider][1].replace('.', '')}_{provider}_sample.csv"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rows", type=positive_count, default=2000, help="rows per provider (default: 2000)")
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--output-dir", type=Path, default=Path("data"))
    parser.add_argument("--providers", nargs="+", choices=sorted(PROVIDERS), default=list(DEFAULT_PROVIDERS),
                        help="providers to generate (default: the original four 1.3 samples)")
    parser.add_argument("--list-providers", action="store_true", help="print the provider directory and exit")
    args = parser.parse_args()
    if args.list_providers:
        for slug, (name, version, docs) in PROVIDERS.items():
            print(f"{slug:12} {name:16} FOCUS {version}  {docs}")
        return 0
    args.output_dir.mkdir(parents=True, exist_ok=True)
    for provider in dict.fromkeys(args.providers):
        # Independent seeded Mersenne Twister instances keep provider selection
        # from changing another provider's bytes. No floats enter cost math.
        rng = random.Random(f"costtorch-focus-1.3:{provider}:{args.seed}")
        columns = COLUMNS[PROVIDERS[provider][1]] + CUSTOM_COLUMNS.get(provider, [])
        path = args.output_dir / sample_name(provider)
        with path.open("w", encoding="utf-8", newline="") as output:
            writer = csv.DictWriter(output, fieldnames=columns, quoting=csv.QUOTE_ALL, lineterminator="\n")
            writer.writeheader()
            generate = row_generator(provider)
            for row_id in range(1, args.rows + 1):
                # Project onto the provider's version so newer columns never leak in.
                row = generate(row_id, rng)
                writer.writerow({column: row.get(column, "") for column in columns})
        print(f"Generated {args.rows} synthetic {provider} rows: {path}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
