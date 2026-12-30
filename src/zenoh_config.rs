//! Zenoh config: loopback only.

use anyhow::{Result, anyhow};

/// Only local processes can connect, at 127.0.0.1:7447.
const CONFIG: &str = r#"{
  listen: { endpoints: ["tcp/127.0.0.1:7447"] },
  scouting: { multicast: { enabled: false } },
}"#;

pub fn load(namespace: Option<&str>) -> Result<zenoh::Config> {
    let mut config =
        zenoh::Config::from_json5(CONFIG).map_err(|e| anyhow!("parsing the Zenoh config: {e}"))?;
    if let Some(namespace) = namespace {
        config
            .insert_json5("namespace", &format!("{namespace:?}"))
            .map_err(|e| anyhow!("setting Zenoh namespace {namespace:?}: {e}"))?;
    }
    Ok(config)
}
