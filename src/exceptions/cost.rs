//! Which cloud resources cost money while nobody uses them.

/// Kinds of AWS resources that cost money while idle: the start of the name, and the full names when only those do
/// (empty: every kind with that start). The first start that fits decides.
const PRICED: [(&str, &[&str]); 34] = [
    ("aws_instance", &["aws_instance"]),
    (
        "aws_db_",
        &["aws_db_instance", "aws_db_proxy", "aws_db_snapshot"],
    ),
    ("aws_rds_", &[]),
    ("aws_nat_gateway", &[]),
    ("aws_lb", &["aws_lb", "aws_lb_trust_store"]),
    ("aws_alb", &[]),
    ("aws_elb", &[]),
    ("aws_eks_", &[]),
    ("aws_ecs_service", &[]),
    ("aws_elasticache_", &[]),
    ("aws_opensearch_", &[]),
    ("aws_elasticsearch_", &[]),
    ("aws_redshift", &[]),
    ("aws_msk_", &[]),
    ("aws_mq_", &[]),
    ("aws_ebs_volume", &[]),
    ("aws_eip", &["aws_eip"]),
    ("aws_autoscaling_group", &[]),
    ("aws_spot_", &[]),
    ("aws_route53domains_", &[]),
    ("aws_vpn_", &[]),
    ("aws_dx_", &[]),
    ("aws_ec2_transit_gateway", &[]),
    ("aws_globalaccelerator_", &[]),
    ("aws_kms_key", &[]),
    ("aws_wafv2_web_acl", &[]),
    ("aws_fsx_", &[]),
    ("aws_workspaces_", &[]),
    ("aws_sagemaker_endpoint", &[]),
    ("aws_kinesis_stream", &[]),
    ("aws_networkfirewall_", &[]),
    ("aws_acmpca_", &[]),
    ("aws_cloudhsm", &[]),
    ("aws_savingsplans_", &[]),
];

/// Providers whose resources cost nothing.
const FREE_PROVIDERS: [&str; 11] = [
    "random",
    "null",
    "local",
    "tls",
    "time",
    "archive",
    "terraform",
    "github",
    "external",
    "http",
    "cloudinit",
];

/// Whether a resource of this kind (`aws_instance`) costs money while idle. The price of a provider that is in no
/// table is not known, so it counts.
pub(super) fn costs(kind: &str) -> bool {
    let provider = kind.split('_').next().unwrap_or(kind);
    if provider != "aws" {
        return !FREE_PROVIDERS.contains(&provider);
    }
    PRICED
        .iter()
        .find(|(start, _)| kind.starts_with(start))
        .is_some_and(|(_, only)| only.is_empty() || only.contains(&kind))
}
