//! Exact historical Go v1..v15 SQL. No added columns or schema version.
//! Only an exclusive native profile owner explicitly opts into migration;
//! read-only probes/preview hosts and ordinary cache opens never call it.
use rusqlite::{Connection,TransactionBehavior};

pub const LEGACY_SCHEMA_VERSION:i64=15;

const MIGRATIONS:[&str;15]=[
    include_str!("../schema-v15/001.sql"),include_str!("../schema-v15/002.sql"),
    include_str!("../schema-v15/003.sql"),include_str!("../schema-v15/004.sql"),
    include_str!("../schema-v15/005.sql"),include_str!("../schema-v15/006.sql"),
    include_str!("../schema-v15/007.sql"),include_str!("../schema-v15/008.sql"),
    include_str!("../schema-v15/009.sql"),include_str!("../schema-v15/010.sql"),
    include_str!("../schema-v15/011.sql"),include_str!("../schema-v15/012.sql"),
    include_str!("../schema-v15/013.sql"),include_str!("../schema-v15/014.sql"),
    include_str!("../schema-v15/015.sql"),
];
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum MigrationError { Unrecognized, Newer, Changed, Read, Sql, Commit }

pub fn owned_version(db:&Connection)->Result<i64,MigrationError> {
    db.pragma_query_value(None,"user_version",|row| row.get(0)).map_err(|_| MigrationError::Read)
}
pub fn migrate_owned(db:&mut Connection)->Result<i64,MigrationError> {
    let start=owned_version(db)?;
    if start>LEGACY_SCHEMA_VERSION { return Err(MigrationError::Newer); }
    if start<0 { return Err(MigrationError::Unrecognized); }
    if start==0 {
        // A virgin cache is empty. Never lay out mail tables over an
        // unrelated SQLite database with no version marker.
        let objects:i64=db.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",[],|row| row.get(0),
        ).map_err(|_| MigrationError::Read)?;
        if objects!=0 { return Err(MigrationError::Unrecognized); }
    }
    for from in start..LEGACY_SCHEMA_VERSION {
        let tx=db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|_| MigrationError::Sql)?;
        if owned_version(&tx)?!=from { return Err(MigrationError::Changed); }
        tx.execute_batch(MIGRATIONS[from as usize]).map_err(|_| MigrationError::Sql)?;
        tx.pragma_update(None,"user_version",from+1).map_err(|_| MigrationError::Sql)?;
        tx.commit().map_err(|_| MigrationError::Commit)?;
    }
    Ok(start)
}
