//! Database migrations.
//!
//! The Python backend created `schema_migrations` and applied every
//! `src/migrations/sql/*.sql` file at startup. This is the same runner, embedded
//! into the binary at compile time so a release image needs no source tree.
//! Migration files are still written to be re-runnable, but `schema_migrations`
//! is honoured so a database created by the Python build is upgraded in place.

use std::collections::HashSet;
use std::path::Path;

use include_dir::{include_dir, Dir};
use sqlx::PgPool;

static MIGRATIONS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/src/migrations/sql");

/// Apply every migration that this database has not recorded yet.
///
/// Returns the number of files applied. The runner stops at the first failure so
/// the process does not start against a half-migrated schema; each file runs in
/// its own transaction and is only recorded when every statement succeeds.
pub async fn run_migrations(pool: &PgPool) -> Result<usize, String> {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS schema_migrations (
               version VARCHAR(255) PRIMARY KEY,
               applied_at TIMESTAMP WITH TIME ZONE DEFAULT CURRENT_TIMESTAMP
           )"#,
    )
    .execute(pool)
    .await
    .map_err(|error| format!("could not create schema_migrations: {error}"))?;

    let applied: HashSet<String> = sqlx::query_scalar("SELECT version FROM schema_migrations")
        .fetch_all(pool)
        .await
        .map_err(|error| format!("could not read schema_migrations: {error}"))?
        .into_iter()
        .collect();

    let mut files: Vec<_> = MIGRATIONS
        .files()
        .filter(|file| {
            file.path()
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("sql"))
        })
        .collect();
    files.sort_by(|left, right| left.path().cmp(right.path()));

    let mut count = 0;
    for file in files {
        let Some(name) = file.path().file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if applied.contains(name) {
            continue;
        }

        let sql = std::str::from_utf8(file.contents())
            .map_err(|error| format!("migration {name} is not valid UTF-8: {error}"))?;

        let mut transaction = pool
            .begin()
            .await
            .map_err(|error| format!("could not begin migration {name}: {error}"))?;
        sqlx::raw_sql(sql)
            .execute(&mut *transaction)
            .await
            .map_err(|error| format!("migration {name} failed: {error}"))?;
        sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
            .bind(name)
            .execute(&mut *transaction)
            .await
            .map_err(|error| format!("could not record migration {name}: {error}"))?;
        transaction
            .commit()
            .await
            .map_err(|error| format!("could not commit migration {name}: {error}"))?;

        tracing::info!(migration = name, "Applied database migration");
        count += 1;
    }

    Ok(count)
}

/// Filenames are exposed for tests that assert the embedded set is complete.
pub fn embedded_migrations() -> Vec<String> {
    let mut names: Vec<String> = MIGRATIONS
        .files()
        .filter_map(|file| {
            let path = file.path();
            (path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("sql")))
            .then(|| {
                Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .flatten()
        })
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_every_sql_migration() {
        let names = embedded_migrations();
        assert!(
            names
                .iter()
                .any(|name| name == "20261025_0001_clip_exports.sql"),
            "clip export migration should be embedded"
        );
        assert!(names
            .iter()
            .any(|name| name == "20260302_0001_performance_schema.sql"));
        assert!(names.windows(2).all(|pair| pair[0] <= pair[1]));
    }
}
