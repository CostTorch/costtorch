"""Regression tests for the standalone synthetic FOCUS sample generator."""

import csv
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from decimal import Decimal


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/generate_focus_v13.py"
FIXTURES = ROOT / "crates/costtorch-test-utils/fixtures"
BUNDLED = [
    "pinecone",
    "mongodb", "snowflake", "oracle", "ovhcloud",
    "aws", "nebius", "azure", "gcp", "grafana", "ibm", "redis", "stackit",
    "alibaba", "tencent", "huawei", "cloudflare", "coreweave", "magalu",
]
DIRECTORY = [*BUNDLED, "vercel", "databricks"]
# Columns whose presence raises the inferred FOCUS version (see costtorch-core FocusVersion).
INTRODUCED = {
    "1.1": {"CapacityReservationId", "CapacityReservationStatus", "CommitmentDiscountQuantity",
            "CommitmentDiscountUnit", "ServiceSubcategory", "SkuMeter", "SkuPriceDetails"},
    "1.2": {"BillingAccountType", "SubAccountType", "PricingCurrency",
            "PricingCurrencyContractedUnitPrice", "PricingCurrencyEffectiveCost",
            "PricingCurrencyListUnitPrice", "InvoiceId"},
    "1.3": {"AllocatedMethodId", "AllocatedMethodDetails", "AllocatedResourceId", "AllocatedResourceName",
            "AllocatedTags", "HostProviderName", "ContractApplied", "ServiceProviderName"},
    "1.4": {"CommitmentProgramEligibilityDetails", "InvoiceDetailId"},
}


def generate(*arguments):
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp) / "samples"
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--rows", "4", "--output-dir", str(directory), *arguments],
            capture_output=True, text=True, check=True,
        )
        if "synthetic" not in result.stderr.lower():
            raise AssertionError(f"Missing synthetic data notice in {result.stderr!r}")
        return {path.name: path.read_bytes() for path in directory.glob("*.csv")}


def inferred_version(headers):
    standard = {header for header in headers if not header.startswith("x_")}
    for version in reversed(INTRODUCED):
        if standard & INTRODUCED[version]:
            return version
    return "1.0"


def rows(files, name):
    return list(csv.DictReader(io.StringIO(files[name].decode())))


class GenerateFocusTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.all_files = generate()
        cls.selected_files = generate("--providers", "mongodb", "snowflake")
        cls.bundled_files = generate("--providers", *BUNDLED)
        cls.directory_files = generate("--providers", *DIRECTORY)
        cls.quirk_files = generate("--providers", "huawei", "coreweave", "redis", "tencent", "cloudflare", "aws")

    def test_cli_creates_directory_and_is_byte_deterministic(self):
        self.assertEqual(self.all_files, generate())
        self.assertEqual(len(self.all_files), 4)
        for content in self.all_files.values():
            rows_ = list(csv.DictReader(io.StringIO(content.decode())))
            self.assertEqual(len(rows_), 4)
            for row in rows_:
                self.assertTrue(row["BillingAccountId"].startswith("synthetic-"))
                self.assertTrue(row["ServiceProviderName"])
                self.assertEqual(row["BillingCurrency"], "USD")
                self.assertLess(row["BillingPeriodStart"], row["BillingPeriodEnd"])

    def test_new_bundled_fixtures_are_reproducible_and_provider_selection_independent(self):
        self.assertEqual(len(self.selected_files), 2)
        for name, content in self.selected_files.items():
            self.assertEqual(content, self.all_files[name])
            self.assertEqual(content, (FIXTURES / name).read_bytes())
        self.assertEqual({name.split("_")[2] for name in self.bundled_files}, set(BUNDLED))
        for name, content in self.bundled_files.items():
            self.assertEqual(content, (FIXTURES / name).read_bytes(), name)
            self.assertEqual(content, self.directory_files[name], name)

    def test_directory_covers_every_focus_data_generator_at_its_latest_version(self):
        listing = subprocess.run(
            [sys.executable, str(SCRIPT), "--list-providers"], capture_output=True, text=True, check=True,
        ).stdout
        providers = {}
        for line in listing.splitlines():
            identity, metadata = line.split(" FOCUS ")
            slug, provider = identity.split(maxsplit=1)
            version, docs = metadata.split()
            providers[slug] = (provider.strip(), version, docs)
        self.assertEqual(len(providers), 21)
        self.assertEqual(set(providers), set(DIRECTORY))
        self.assertEqual(providers["pinecone"], (
            "Pinecone", "1.4", "https://docs.pinecone.io/admin/billing/download-usage-report",
        ))
        self.assertEqual(providers["magalu"], (
            "Magalu Cloud", "1.0", "https://docs.magalu.cloud/docs/finops/bss/billing-info/focus-invoice",
        ))
        for provider in ("OVHcloud", "Oracle Cloud", "Nebius", "Grafana Cloud", "IBM Cloud", "Redis", "STACKIT",
                        "Alibaba Cloud", "Tencent Cloud", "Huawei Cloud", "Cloudflare", "CoreWeave", "AWS"):
            self.assertIn(provider, listing)
        self.assertEqual(len(self.directory_files), len(providers))
        for name in self.directory_files:
            records = rows(self.directory_files, name)
            self.assertEqual(len(records), 4, name)
            headers = list(records[0])
            slug = name.split("_")[2]
            provider, version, _ = providers[slug]
            self.assertEqual(name, f"focus_v{version.replace('.', '')}_{slug}_sample.csv")
            self.assertEqual(inferred_version(headers), version, name)
            for row in records:
                if version in ("1.3", "1.4"):
                    self.assertEqual(row["ServiceProviderName"], provider, name)
                if version != "1.4":
                    self.assertEqual(row["ProviderName"], provider, name)
                self.assertTrue(row["InvoiceIssuerName"])
                for header in ("BilledCost", "EffectiveCost", "BillingCurrency", "BillingAccountId",
                               "ChargeCategory", "ChargePeriodStart", "ChargePeriodEnd"):
                    self.assertTrue(row[header], f"{name}: empty mandatory {header}")
                if version == "1.3" and slug not in ("vercel", "databricks"):
                    for header in ("HostProviderName", "ServiceProviderName", "PublisherName", "ChargeDescription"):
                        self.assertTrue(row[header], f"{name}: empty 1.3 mandatory {header}")

    def test_pinecone_uses_v14_headers_and_distinct_invoice_details(self):
        pinecone = rows(self.directory_files, "focus_v14_pinecone_sample.csv")
        oracle = rows(self.directory_files, "focus_v13_oracle_sample.csv")
        standard = {key for key in pinecone[0] if not key.startswith("x_")}
        v13 = {key for key in oracle[0] if not key.startswith("x_")}
        self.assertEqual(standard, (v13 - {"ProviderName", "PublisherName"}) | INTRODUCED["1.4"])
        self.assertEqual({row["SkuMeter"] for row in pinecone}, {"read_units", "write_units"})
        self.assertEqual(len({row["InvoiceId"] for row in pinecone}), 1)
        self.assertEqual(len({row["InvoiceDetailId"] for row in pinecone}), 4)
        for row in pinecone:
            self.assertTrue(row["InvoiceId"] and row["InvoiceDetailId"])
            self.assertEqual(row["HostProviderName"], "AWS")
            self.assertEqual(row["BillingCurrency"], "USD")
            self.assertEqual(row["ResourceType"], "index")
            self.assertTrue(row["x_OrganizationId"])
            self.assertNotEqual(row["BillingAccountId"], row["x_OrganizationId"])
            self.assertIsInstance(json.loads(row["x_ProjectMetadata"]), dict)

    def test_magalu_uses_v10_headers_and_brl_without_unavailable_dimensions(self):
        magalu = rows(self.directory_files, "focus_v10_magalu_sample.csv")
        self.assertEqual(len(magalu[0]), 43)
        for row in magalu:
            self.assertEqual(row["BillingCurrency"], "BRL")
            self.assertEqual(row["RegionName"], "br-se1")
            self.assertTrue(row["ResourceId"])
            for key in ("RegionId", "ResourceName", "ResourceType", "SubAccountId",
                        "SubAccountName", "SkuPriceId", "Tags"):
                self.assertEqual(row[key], "", key)

    def test_pinecone_and_magalu_preserve_exact_subcent_costs(self):
        for name in ("focus_v14_pinecone_sample.csv", "focus_v10_magalu_sample.csv"):
            for row in rows(self.directory_files, name):
                quantity = Decimal(row["PricingQuantity"])
                self.assertEqual(Decimal(row["ListCost"]), quantity * Decimal(row["ListUnitPrice"]))
                contracted = quantity * Decimal(row["ContractedUnitPrice"])
                self.assertNotEqual(contracted, contracted.quantize(Decimal("0.01")))
                for key in ("BilledCost", "EffectiveCost", "ContractedCost"):
                    self.assertEqual(Decimal(row[key]), contracted, f"{name}: {key}")

    def test_provider_semantics_preserve_exact_costs_and_context(self):
        mongodb = rows(self.all_files, "focus_v13_mongodb_sample.csv")
        snowflake = rows(self.all_files, "focus_v13_snowflake_sample.csv")
        self.assertEqual({row["PricingCurrency"] for row in mongodb}, {"Atlas Credits"})
        for row in mongodb:
            self.assertEqual(
                Decimal(row["PricingCurrencyEffectiveCost"]) * Decimal(row["x_PricingCurrencyRate"]),
                Decimal(row["EffectiveCost"]),
            )
            self.assertEqual(
                Decimal(row["ContractedUnitPrice"]) * Decimal(row["PricingQuantity"]),
                Decimal(row["ContractedCost"]),
            )
            self.assertIsInstance(json.loads(row["ContractApplied"]), dict)
            self.assertTrue(row["x_AtlasSku"])
        self.assertTrue(any(row["ConsumedUnit"] != row["PricingUnit"] for row in snowflake))
        self.assertTrue(any(row["BilledCost"] != row["ContractedCost"] for row in snowflake))
        self.assertTrue(any(row["ChargeClass"] == "Correction" for row in snowflake))
        self.assertTrue(all(not row["InvoiceId"] for row in snowflake))

    def test_documented_provider_quirks_survive_version_projection(self):
        files = self.quirk_files
        huawei = rows(files, "focus_v10_huawei_sample.csv")
        self.assertTrue(all(row["PricingUnit"] == "" and row["SkuPriceId"] == "" and row["PublisherName"] == "" for row in huawei))
        self.assertNotIn("BillingAccountType", huawei[0])
        coreweave = rows(files, "focus_v10_coreweave_sample.csv")
        self.assertTrue(all(row["ChargeDescription"] == "" and row["ResourceType"] == "" and row["ResourceId"] == "" for row in coreweave))
        self.assertTrue({row["ConsumedUnit"] for row in coreweave} <= {"GPU-Hours", "GiB-Hours", "IP-Hours"})
        redis = rows(files, "focus_v12_redis_sample.csv")
        self.assertEqual({row["ServiceCategory"] for row in redis}, {"Databases"})
        self.assertEqual({row["ServiceSubcategory"] for row in redis}, {"Caching"})
        self.assertTrue(all(row["x_ComponentName"] and row["x_OwnerAccountID"] for row in rows(files, "focus_v10_tencent_sample.csv")))
        self.assertTrue(all(row["RegionId"] == "" for row in rows(files, "focus_v10_cloudflare_sample.csv")))
        aws = rows(files, "focus_v12_aws_sample.csv")
        self.assertNotIn("ServiceProviderName", aws[0])
        self.assertTrue(all(row["ResourceId"].startswith("arn:aws:") and row["InvoiceId"] for row in aws))
        for row in huawei + coreweave + redis + aws:
            self.assertEqual(Decimal(row["ListUnitPrice"]) * Decimal(row["PricingQuantity"]), Decimal(row["ListCost"]))
            self.assertEqual(Decimal(row["ContractedUnitPrice"]) * Decimal(row["PricingQuantity"]), Decimal(row["ContractedCost"]))

    def test_invalid_row_count_does_not_write_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "--rows", "0", "--output-dir", tmp],
                capture_output=True, text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(list(Path(tmp).iterdir()))

    def test_contract_keys_follow_published_focus13_errata(self):
        for content in (self.all_files["focus_v13_mongodb_sample.csv"], self.all_files["focus_v13_snowflake_sample.csv"]):
            for row in csv.DictReader(io.StringIO(content.decode())):
                for element in json.loads(row["ContractApplied"])["Elements"]:
                    self.assertIn("ContractId", element)
                    self.assertIn("ContractCommitmentId", element)
                    self.assertNotIn("ContractID", element)
                    self.assertNotIn("ContractCommitmentID", element)


if __name__ == "__main__":
    unittest.main()
