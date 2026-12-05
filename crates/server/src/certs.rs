//! Self-signed certificate generation.

use anyhow::{Context, Result};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

#[derive(clap::Args, Default)]
pub struct GenCertsArgs {
    #[arg(long)]
    pub dir: Option<PathBuf>,
    #[arg(long, value_delimiter = ',')]
    pub hosts: Vec<String>,
}

pub fn run_gen_certs(args: GenCertsArgs) -> Result<()> {
    let dir = args.dir.unwrap_or_else(|| {
        PathBuf::from(std::env::var("CERT_DIR").unwrap_or_else(|_| "data/certs".to_string()))
    });
    let hosts = if args.hosts.is_empty() {
        vec!["localhost".to_string()]
    } else {
        args.hosts
    };
    generate_certs(&dir, &hosts)?;
    println!(
        "certificates written to {}/cert.pem and {}/key.pem",
        dir.display(),
        dir.display()
    );
    Ok(())
}

/// Returns existing certificate paths, generating a self-signed pair if absent.
pub fn ensure_certs(dir: &Path, host: &str) -> Result<(PathBuf, PathBuf)> {
    let certificate = dir.join("cert.pem");
    let key = dir.join("key.pem");
    if certificate.exists() && key.exists() {
        return Ok((certificate, key));
    }
    let mut hosts = vec![host.to_string()];
    if let Ok(hostname) = std::env::var("HOSTNAME")
        && !hostname.trim().is_empty()
    {
        hosts.push(hostname);
    }
    generate_certs(dir, &hosts)?;
    Ok((certificate, key))
}

fn generate_certs(dir: &Path, hosts: &[String]) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create certificate directory {}", dir.display()))?;
    crate::permissions::restrict(dir, 0o700);

    let mut dns_names = Vec::new();
    let mut addresses = Vec::new();
    for host in hosts {
        match host.parse::<IpAddr>() {
            Ok(address) => addresses.push(address),
            Err(_) => {
                let host = host.trim();
                if !host.is_empty() && host != "0.0.0.0" && host != "::" {
                    dns_names.push(host.to_string());
                }
            }
        }
    }
    if !dns_names.iter().any(|name| name == "localhost") {
        dns_names.push("localhost".to_string());
    }

    let mut params = rcgen::CertificateParams::new(dns_names)
        .context("invalid certificate subject alternative names")?;
    for address in addresses {
        params
            .subject_alt_names
            .push(rcgen::SanType::IpAddress(address));
    }
    params
        .subject_alt_names
        .push(rcgen::SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    params
        .subject_alt_names
        .push(rcgen::SanType::IpAddress(IpAddr::V6(Ipv6Addr::LOCALHOST)));

    let key_pair = rcgen::KeyPair::generate().context("cannot generate a private key")?;
    let certificate = params
        .self_signed(&key_pair)
        .context("cannot self-sign the certificate")?;
    std::fs::write(dir.join("cert.pem"), certificate.pem()).context("cannot write cert.pem")?;
    std::fs::write(dir.join("key.pem"), key_pair.serialize_pem())
        .context("cannot write key.pem")?;
    crate::permissions::restrict(&dir.join("cert.pem"), 0o644);
    crate::permissions::restrict(&dir.join("key.pem"), 0o600);
    tracing::info!(directory = %dir.display(), "generated a self-signed certificate");
    Ok(())
}
