//! Service descriptions shared by the synthetic catalog and the B2C demo.
//! Each scenario chooses its own SKU and exact decimal price.

#[derive(Debug, Clone, Copy)]
pub struct Product {
    pub name: &'static str,
    pub category: &'static str,
    pub resource_type: &'static str,
    pub pricing_unit: &'static str,
    pub consumed_unit: &'static str,
}

pub const fn product(
    name: &'static str,
    category: &'static str,
    resource_type: &'static str,
    unit: &'static str,
) -> Product {
    Product {
        name,
        category,
        resource_type,
        pricing_unit: unit,
        consumed_unit: unit,
    }
}

impl Product {
    pub const fn consumed_as(self, consumed_unit: &'static str) -> Self {
        Self {
            consumed_unit,
            ..self
        }
    }
}

pub const fn gb_month(name: &'static str, resource_type: &'static str) -> Product {
    product(name, "Storage", resource_type, "GB-Month").consumed_as("GB")
}

pub const AWS_EC2: Product = product("Amazon EC2", "Compute", "Instance", "Hours");
pub const AWS_RDS: Product = product("Amazon RDS", "Database", "DB Instance", "Hours");
pub const AWS_S3: Product = gb_month("Amazon S3", "Bucket");
pub const AWS_LAMBDA: Product = product("AWS Lambda", "Compute", "Function", "GB-Seconds");

pub const AZURE_VM: Product = product(
    "Virtual Machines",
    "Compute",
    "Microsoft.Compute/virtualMachines",
    "Hours",
);
pub const AZURE_BLOB: Product = gb_month("Storage Accounts", "Microsoft.Storage/storageAccounts");
pub const AZURE_FUNCTIONS: Product = product(
    "Azure Functions",
    "Compute",
    "Microsoft.Web/sites",
    "GB-Seconds",
);

pub const SNOWFLAKE_STORAGE: Product = product("STORAGE", "Storage", "Database", "TB");

pub const MONGODB_ATLAS: Product = product("MongoDB Atlas", "Database", "Cluster", "Hours");
pub const MONGODB_ATLAS_SEARCH: Product =
    product("Atlas Search", "Database", "Search Index", "Hours");

pub const DATABRICKS_SQL: Product = product("SQL", "Database", "SQL Warehouse", "DBU");

pub const VERCEL_EDGE: Product = product("Vercel Edge", "Networking", "Edge Network", "GB");
pub const VERCEL_BLOB: Product = gb_month("Vercel Blob", "Blob Store");
pub const VERCEL_BUILD: Product = product("Vercel Build", "Compute", "Build", "Build-Minutes");
pub const VERCEL_AI_GATEWAY: Product = product(
    "Vercel AI Gateway",
    "AI and Machine Learning",
    "Gateway",
    "Requests",
);

pub const OVH_INSTANCE: Product = product("Public Cloud Instance", "Compute", "Instance", "Hours");
pub const OVH_OBJECT_STORAGE: Product = gb_month("Object Storage", "Bucket");

pub const ORACLE_COMPUTE: Product = product("Compute Instance", "Compute", "instance", "Hours");
pub const ORACLE_AUTONOMOUS: Product = product(
    "Autonomous Database",
    "Database",
    "autonomousdatabase",
    "OCPU-Hours",
);

pub const NEBIUS_GPU: Product = product(
    "GPU Virtual Machines",
    "AI and Machine Learning",
    "gpu-instance",
    "GPU-Hours",
);
pub const NEBIUS_STORAGE: Product = gb_month("Object Storage", "bucket");

pub const GRAFANA_METRICS: Product = product(
    "Grafana Cloud Metrics",
    "Management",
    "Stack",
    "Active Series",
);
pub const GRAFANA_LOKI: Product = product("Grafana Loki", "Management", "Stack", "GB");

pub const IBM_VSI: Product = product("Virtual Servers", "Compute", "server", "Hours");
pub const IBM_COS: Product = gb_month("Cloud Object Storage", "bucket");

pub const REDIS_PRO: Product = product("Redis Cloud Pro", "Database", "database", "Hours");

pub const STACKIT_COMPUTE: Product = product("STACKIT Compute", "Compute", "server", "Hours");
pub const STACKIT_SKE: Product =
    product("STACKIT Kubernetes Engine", "Compute", "cluster", "Hours");

pub const ALIBABA_ECS: Product = product("Elastic Compute Service", "Compute", "instance", "Hours");
pub const ALIBABA_RDS: Product = product("ApsaraDB RDS", "Database", "dbinstance", "Hours");
pub const ALIBABA_OSS: Product = gb_month("Object Storage Service", "bucket");

pub const TENCENT_CVM: Product = product("Cloud Virtual Machine", "Compute", "instance", "Hours");
pub const TENCENT_COS: Product = gb_month("Cloud Object Storage", "bucket");

pub const HUAWEI_ECS: Product = product("ECS", "Compute", "server", "Hours");
pub const HUAWEI_OBS: Product = gb_month("OBS", "bucket");

pub const CLOUDFLARE_WORKERS: Product = product("Workers", "Compute", "Script", "Requests");
pub const CLOUDFLARE_CDN: Product = product("Content Delivery Network", "Networking", "Zone", "GB");
pub const CLOUDFLARE_DDOS: Product = product("DDoS Protection", "Security", "Zone", "Hours");

pub const COREWEAVE_CKS: Product = product(
    "CoreWeave Kubernetes Service",
    "AI and Machine Learning",
    "Node",
    "GPU-Hours",
);
pub const COREWEAVE_STORAGE: Product = product("Object Storage", "Storage", "Bucket", "GiB-Hours");
