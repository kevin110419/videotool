use crate::db::Database;
use crate::runtime::hardware::BackendKind;
use crate::runtime::manifest::{AssetKind, RuntimeComponent};
use crate::runtime::RuntimeError;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAsset {
    pub asset_id: String,
    pub kind: AssetKind,
    pub component: RuntimeComponent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendKind>,
    pub version: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub install_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint_path: Option<String>,
    pub installed_at: String,
}

impl InstalledAsset {
    /// 설치 경로와 진입 파일이 실제 로컬 디스크에 존재하는지 검증한다.
    pub fn exists_on_disk(&self) -> bool {
        let dir = Path::new(&self.install_dir);
        if !dir.is_dir() {
            return false;
        }
        if let Some(entry) = self.entrypoint_path.as_deref() {
            return Path::new(entry).is_file();
        }
        std::fs::read_dir(dir)
            .ok()
            .and_then(|mut iter| iter.next())
            .is_some()
    }
}

pub fn upsert_installed_asset(db: &Database, asset: &InstalledAsset) -> Result<(), RuntimeError> {
    db.with_conn(|conn| {
        // 같은 폴더에 다른 자산을 설치하면 이전 자산의 파일은 남아 있지 않다.
        conn.execute(
            "DELETE FROM installed_assets WHERE install_dir = ?1 AND asset_id <> ?2",
            params![asset.install_dir, asset.asset_id],
        )?;
        conn.execute(
            "
            INSERT INTO installed_assets (
                asset_id, kind, component, backend, version, sha256,
                size_bytes, install_dir, entrypoint_path
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(asset_id) DO UPDATE SET
                kind = excluded.kind,
                component = excluded.component,
                backend = excluded.backend,
                version = excluded.version,
                sha256 = excluded.sha256,
                size_bytes = excluded.size_bytes,
                install_dir = excluded.install_dir,
                entrypoint_path = excluded.entrypoint_path,
                installed_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            ",
            params![
                asset.asset_id,
                asset.kind.as_str(),
                asset.component.as_str(),
                asset.backend.map(|b| b.as_str()),
                asset.version,
                asset.sha256.to_ascii_lowercase(),
                i64::try_from(asset.size_bytes).unwrap_or(i64::MAX),
                asset.install_dir,
                asset.entrypoint_path,
            ],
        )?;
        Ok(())
    })?;
    Ok(())
}

pub fn get_installed_asset(
    db: &Database,
    asset_id: &str,
) -> Result<Option<InstalledAsset>, RuntimeError> {
    let record = db.with_conn(|conn| {
        conn.query_row(
            "
            SELECT asset_id, kind, component, backend, version, sha256,
                   size_bytes, install_dir, entrypoint_path, installed_at
            FROM installed_assets
            WHERE asset_id = ?1
            ",
            params![asset_id],
            row_to_installed_asset,
        )
        .optional()
    })?;
    Ok(record)
}

pub fn find_installed_asset(
    db: &Database,
    component: RuntimeComponent,
    backend: Option<BackendKind>,
) -> Result<Option<InstalledAsset>, RuntimeError> {
    let record = db.with_conn(|conn| match backend {
        Some(backend_kind) => conn
            .query_row(
                "
                SELECT asset_id, kind, component, backend, version, sha256,
                       size_bytes, install_dir, entrypoint_path, installed_at
                FROM installed_assets
                WHERE component = ?1 AND backend = ?2
                ORDER BY installed_at DESC
                LIMIT 1
                ",
                params![component.as_str(), backend_kind.as_str()],
                row_to_installed_asset,
            )
            .optional(),
        None => conn
            .query_row(
                "
                SELECT asset_id, kind, component, backend, version, sha256,
                       size_bytes, install_dir, entrypoint_path, installed_at
                FROM installed_assets
                WHERE component = ?1 AND backend IS NULL
                ORDER BY installed_at DESC
                LIMIT 1
                ",
                params![component.as_str()],
                row_to_installed_asset,
            )
            .optional(),
    })?;
    Ok(record)
}

pub fn list_installed_assets(db: &Database) -> Result<Vec<InstalledAsset>, RuntimeError> {
    let assets = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "
            SELECT asset_id, kind, component, backend, version, sha256,
                   size_bytes, install_dir, entrypoint_path, installed_at
            FROM installed_assets
            ORDER BY component ASC, backend ASC, asset_id ASC
            ",
        )?;
        let rows = stmt.query_map([], row_to_installed_asset)?;
        let mut result = Vec::new();
        for row in rows {
            result.push(row?);
        }
        Ok(result)
    })?;
    Ok(assets)
}

pub fn delete_installed_asset(db: &Database, asset_id: &str) -> Result<(), RuntimeError> {
    db.with_conn(|conn| {
        conn.execute(
            "DELETE FROM installed_assets WHERE asset_id = ?1",
            params![asset_id],
        )?;
        Ok(())
    })?;
    Ok(())
}

fn row_to_installed_asset(row: &Row<'_>) -> rusqlite::Result<InstalledAsset> {
    let kind_raw: String = row.get(1)?;
    let component_raw: String = row.get(2)?;
    let backend_raw: Option<String> = row.get(3)?;
    let size_i64: i64 = row.get(6)?;

    let kind = AssetKind::parse(&kind_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("invalid asset kind: {kind_raw}").into(),
        )
    })?;
    let component = RuntimeComponent::parse(&component_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            format!("invalid runtime component: {component_raw}").into(),
        )
    })?;
    let backend = match backend_raw {
        Some(raw) => Some(BackendKind::parse(&raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                format!("invalid backend: {raw}").into(),
            )
        })?),
        None => None,
    };

    Ok(InstalledAsset {
        asset_id: row.get(0)?,
        kind,
        component,
        backend,
        version: row.get(4)?,
        sha256: row.get(5)?,
        size_bytes: u64::try_from(size_i64).unwrap_or(0),
        install_dir: row.get(7)?,
        entrypoint_path: row.get(8)?,
        installed_at: row.get(9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn inventory_round_trips_and_validates_disk_presence() {
        let temp = TempDir::new().expect("temp dir");
        let db = Database::initialize(&temp.path().join("db.sqlite")).expect("init db");
        let install_dir = temp.path().join("runtimes").join("whisper").join("cpu");
        fs::create_dir_all(&install_dir).expect("mkdir install");
        let entry = install_dir.join("whisper-cli.exe");
        fs::write(&entry, b"binary").expect("write entry");

        let asset = InstalledAsset {
            asset_id: "whisper-cpu-win-x64".to_string(),
            kind: AssetKind::Runtime,
            component: RuntimeComponent::Whisper,
            backend: Some(BackendKind::Cpu),
            version: "1.7.0".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 6,
            install_dir: install_dir.to_string_lossy().into_owned(),
            entrypoint_path: Some(entry.to_string_lossy().into_owned()),
            installed_at: String::new(),
        };

        upsert_installed_asset(&db, &asset).expect("upsert");
        let found = find_installed_asset(&db, RuntimeComponent::Whisper, Some(BackendKind::Cpu))
            .expect("find")
            .expect("present");
        assert_eq!(found.asset_id, asset.asset_id);
        assert!(found.exists_on_disk());
        assert!(!found.installed_at.is_empty());

        fs::remove_file(&entry).expect("remove entry");
        assert!(!found.exists_on_disk());
    }
}
