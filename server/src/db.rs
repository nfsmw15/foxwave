//! The database: one SQLite file (`foxwave.db`) for the whole instance.
//! Every table of a virtual server carries its id in a `vserver` column.
//!
//! The servers keep working on their data in memory; what changed is written
//! here in the background (see `persist::Persister`). Each save compares the
//! new state with what was written last and only touches rows that differ,
//! all in one transaction.
//!
//! Composite values (icons, codecs, access lists, password hashes, quotas)
//! are stored as JSON text; everything else has its own column. The SQL is
//! kept plain so another database (MariaDB) can be added later.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::de::DeserializeOwned;
use serde::Serialize;
use foxwave_protocol::{ChannelId, ChannelLifetime, ChannelStyle, GroupInfo, HistoryEntry, InstanceSettings, Permissions};

use crate::channel_files::ChannelFileEntry;
use crate::files::StoredFile;
use crate::instance::{InstanceData, VServerEntry};
use crate::persist::{
    Ban, ChannelMembership, ChatHistory, Invite, Persisted, PrivilegeKey, StoredChannel, StoredSettings, StoredUser,
};
use crate::state::KnownClientRecord;

pub const DB_FILE: &str = "foxwave.db";
/// Its name before the renaming.
pub const OLD_DB_FILE: &str = "voicechat.db";

/// Gives the database of older versions its new name.
pub fn adopt_old_file(data_dir: &Path) -> anyhow::Result<()> {
    let (old, new) = (data_dir.join(OLD_DB_FILE), data_dir.join(DB_FILE));
    if new.exists() || !old.exists() {
        return Ok(());
    }
    {
        // Recent changes may still be in the separate WAL file: bring them
        // into the database, or renaming would lose them.
        let conn = Connection::open(&old).with_context(|| format!("opening {}", old.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        anyhow::ensure!(busy == 0, "{} is in use by another server", old.display());
    }
    std::fs::rename(&old, &new).with_context(|| format!("renaming {}", old.display()))?;
    tracing::info!("database renamed to {DB_FILE}");
    Ok(())
}
const SCHEMA_VERSION: i64 = 5;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS instance (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS vservers (
    id INTEGER PRIMARY KEY,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    quota TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS instance_admins (
    uid TEXT PRIMARY KEY,
    name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS server_settings (
    vserver INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    max_clients INTEGER NOT NULL,
    max_channels INTEGER NOT NULL,
    min_security_level INTEGER NOT NULL,
    password TEXT,
    icon TEXT NOT NULL,
    chat_history INTEGER NOT NULL,
    default_channel INTEGER NOT NULL,
    default_group INTEGER NOT NULL,
    next_channel_id INTEGER NOT NULL,
    next_ban_id INTEGER NOT NULL,
    default_channel_group INTEGER NOT NULL,
    channel_admin_group INTEGER NOT NULL,
    channel_files INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS channels (
    vserver INTEGER NOT NULL,
    id INTEGER NOT NULL,
    parent INTEGER,
    name TEXT NOT NULL,
    topic TEXT NOT NULL,
    password TEXT,
    sort_order INTEGER NOT NULL,
    codec TEXT NOT NULL,
    icon TEXT NOT NULL,
    needed_talk_power INTEGER NOT NULL,
    access TEXT NOT NULL,
    style TEXT NOT NULL DEFAULT 'null',
    description TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (vserver, id)
);
CREATE TABLE IF NOT EXISTS server_groups (
    vserver INTEGER NOT NULL,
    id INTEGER NOT NULL,
    name TEXT NOT NULL,
    permissions INTEGER NOT NULL,
    talk_power INTEGER NOT NULL,
    icon TEXT NOT NULL,
    PRIMARY KEY (vserver, id)
);
CREATE TABLE IF NOT EXISTS channel_groups (
    vserver INTEGER NOT NULL,
    id INTEGER NOT NULL,
    name TEXT NOT NULL,
    permissions INTEGER NOT NULL,
    talk_power INTEGER NOT NULL,
    icon TEXT NOT NULL,
    PRIMARY KEY (vserver, id)
);
CREATE TABLE IF NOT EXISTS users (
    vserver INTEGER NOT NULL,
    uid TEXT NOT NULL,
    group_id INTEGER NOT NULL,
    last_nickname TEXT NOT NULL,
    PRIMARY KEY (vserver, uid)
);
CREATE TABLE IF NOT EXISTS channel_members (
    vserver INTEGER NOT NULL,
    channel INTEGER NOT NULL,
    uid TEXT NOT NULL,
    group_id INTEGER NOT NULL,
    nickname TEXT NOT NULL,
    PRIMARY KEY (vserver, channel, uid)
);
CREATE TABLE IF NOT EXISTS privilege_keys (
    vserver INTEGER NOT NULL,
    token TEXT NOT NULL,
    group_id INTEGER NOT NULL,
    description TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (vserver, token)
);
CREATE TABLE IF NOT EXISTS bans (
    vserver INTEGER NOT NULL,
    id INTEGER NOT NULL,
    uid TEXT,
    ip TEXT,
    nickname TEXT NOT NULL,
    reason TEXT NOT NULL,
    banned_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    PRIMARY KEY (vserver, id)
);
CREATE TABLE IF NOT EXISTS invites (
    vserver INTEGER NOT NULL,
    token TEXT NOT NULL,
    description TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    max_uses INTEGER,
    uses INTEGER NOT NULL,
    PRIMARY KEY (vserver, token)
);
CREATE TABLE IF NOT EXISTS admitted (
    vserver INTEGER NOT NULL,
    uid TEXT NOT NULL,
    PRIMARY KEY (vserver, uid)
);
CREATE TABLE IF NOT EXISTS known_clients (
    vserver INTEGER NOT NULL,
    uid TEXT NOT NULL,
    nickname TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    connections INTEGER NOT NULL,
    last_ip TEXT NOT NULL,
    PRIMARY KEY (vserver, uid)
);
CREATE TABLE IF NOT EXISTS chat_messages (
    vserver INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    channel INTEGER,
    from_name TEXT NOT NULL,
    from_uid TEXT NOT NULL,
    body TEXT NOT NULL,
    time_ms INTEGER NOT NULL,
    attachment TEXT,
    msg_id INTEGER NOT NULL DEFAULT 0,
    edited INTEGER NOT NULL DEFAULT 0,
    removed_by TEXT,
    PRIMARY KEY (vserver, seq)
);
CREATE TABLE IF NOT EXISTS channel_files (
    vserver INTEGER NOT NULL,
    id INTEGER NOT NULL,
    channel INTEGER NOT NULL,
    parent INTEGER,
    name TEXT NOT NULL,
    folder INTEGER NOT NULL,
    size INTEGER NOT NULL,
    blob TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    uploader_uid TEXT NOT NULL,
    uploader_name TEXT NOT NULL,
    uploaded_at INTEGER NOT NULL,
    PRIMARY KEY (vserver, id)
);
CREATE TABLE IF NOT EXISTS chat_files (
    vserver INTEGER NOT NULL,
    id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    image INTEGER NOT NULL,
    uploaded_at INTEGER NOT NULL,
    PRIMARY KEY (vserver, id)
);
";

/// Brings a database written by an older version up to `SCHEMA_VERSION`.
fn migrate(conn: &Connection, from: i64) -> anyhow::Result<()> {
    // Columns are only added where missing: tables created just now by
    // `SCHEMA` already have them.
    if from < 2 {
        // Message ids, edits and moderator removals.
        add_column(conn, "chat_messages", "msg_id", "INTEGER NOT NULL DEFAULT 0")?;
        add_column(conn, "chat_messages", "edited", "INTEGER NOT NULL DEFAULT 0")?;
        add_column(conn, "chat_messages", "removed_by", "TEXT")?;
    }
    if from < 3 {
        // Channel files: the server switch, and everyone may look at and
        // download them unless an admin decides otherwise (bit 18).
        add_column(conn, "server_settings", "channel_files", "INTEGER NOT NULL DEFAULT 1")?;
        conn.execute("UPDATE server_groups SET permissions = permissions | 262144", [])?;
    }
    if from < 4 {
        // How channels look, and their descriptions.
        add_column(conn, "channels", "style", "TEXT NOT NULL DEFAULT 'null'")?;
        add_column(conn, "channels", "description", "TEXT NOT NULL DEFAULT ''")?;
    }
    if from < 5 {
        // Temporary channels below other channels became a right of their own
        // (bit 21). Who may create every kind of channel (bit 2) gets it, so
        // they still outrank a group an admin gives it to.
        conn.execute("UPDATE server_groups SET permissions = permissions | 2097152 WHERE permissions & 4", [])?;
    }
    if from < SCHEMA_VERSION {
        conn.execute(
            "UPDATE meta SET value = ?1 WHERE name = 'schema_version'",
            [SCHEMA_VERSION.to_string()],
        )?;
        tracing::info!("database updated from schema {from} to {SCHEMA_VERSION}");
    }
    Ok(())
}

fn add_column(conn: &Connection, table: &str, column: &str, decl: &str) -> anyhow::Result<()> {
    let exists = conn
        .prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?
        .exists([column])?;
    if !exists {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"), [])?;
    }
    Ok(())
}

/// A table synchronised row by row; the first `keys` columns are its key.
struct Table {
    name: &'static str,
    cols: &'static [&'static str],
    keys: usize,
}

const CHANNELS: Table = Table {
    name: "channels",
    cols: &["vserver", "id", "parent", "name", "topic", "password", "sort_order", "codec", "icon", "needed_talk_power", "access", "style", "description"],
    keys: 2,
};
const SERVER_GROUPS: Table = Table {
    name: "server_groups",
    cols: &["vserver", "id", "name", "permissions", "talk_power", "icon"],
    keys: 2,
};
const CHANNEL_GROUPS: Table = Table {
    name: "channel_groups",
    cols: &["vserver", "id", "name", "permissions", "talk_power", "icon"],
    keys: 2,
};
const USERS: Table = Table {
    name: "users",
    cols: &["vserver", "uid", "group_id", "last_nickname"],
    keys: 2,
};
const CHANNEL_MEMBERS: Table = Table {
    name: "channel_members",
    cols: &["vserver", "channel", "uid", "group_id", "nickname"],
    keys: 3,
};
const PRIVILEGE_KEYS: Table = Table {
    name: "privilege_keys",
    cols: &["vserver", "token", "group_id", "description", "created_by", "created_at"],
    keys: 2,
};
const BANS: Table = Table {
    name: "bans",
    cols: &["vserver", "id", "uid", "ip", "nickname", "reason", "banned_by", "created_at", "expires_at"],
    keys: 2,
};
const INVITES: Table = Table {
    name: "invites",
    cols: &["vserver", "token", "description", "created_by", "created_at", "expires_at", "max_uses", "uses"],
    keys: 2,
};
const ADMITTED: Table = Table {
    name: "admitted",
    cols: &["vserver", "uid"],
    keys: 2,
};
const SERVER_SETTINGS: Table = Table {
    name: "server_settings",
    cols: &[
        "vserver",
        "name",
        "description",
        "max_clients",
        "max_channels",
        "min_security_level",
        "password",
        "icon",
        "chat_history",
        "default_channel",
        "default_group",
        "next_channel_id",
        "next_ban_id",
        "default_channel_group",
        "channel_admin_group",
        "channel_files",
    ],
    keys: 1,
};
const CHANNEL_FILES: Table = Table {
    name: "channel_files",
    cols: &[
        "vserver",
        "id",
        "channel",
        "parent",
        "name",
        "folder",
        "size",
        "blob",
        "sha256",
        "uploader_uid",
        "uploader_name",
        "uploaded_at",
    ],
    keys: 2,
};
const KNOWN_CLIENTS: Table = Table {
    name: "known_clients",
    cols: &["vserver", "uid", "nickname", "first_seen", "last_seen", "connections", "last_ip"],
    keys: 2,
};
const CHAT_MESSAGES: Table = Table {
    name: "chat_messages",
    cols: &[
        "vserver",
        "seq",
        "channel",
        "from_name",
        "from_uid",
        "body",
        "time_ms",
        "attachment",
        "msg_id",
        "edited",
        "removed_by",
    ],
    keys: 2,
};
const CHAT_FILES: Table = Table {
    name: "chat_files",
    cols: &["vserver", "id", "seq", "name", "size", "image", "uploaded_at"],
    keys: 2,
};
const VSERVERS: Table = Table {
    name: "vservers",
    cols: &["id", "slug", "name", "enabled", "quota"],
    keys: 1,
};
const INSTANCE_ADMINS: Table = Table {
    name: "instance_admins",
    cols: &["uid", "name"],
    keys: 1,
};
const INSTANCE: Table = Table {
    name: "instance",
    cols: &["name", "value"],
    keys: 1,
};

type Row = Vec<Value>;

fn int(v: impl TryInto<i64>) -> Value {
    Value::Integer(v.try_into().unwrap_or(i64::MAX))
}

fn opt_int(v: Option<impl TryInto<i64>>) -> Value {
    v.map_or(Value::Null, int)
}

fn text(v: &str) -> Value {
    Value::Text(v.to_string())
}

fn opt_text(v: Option<&str>) -> Value {
    v.map_or(Value::Null, text)
}

fn json(v: &impl Serialize) -> Value {
    Value::Text(serde_json::to_string(v).expect("plain data serializes"))
}

fn opt_json<T: Serialize>(v: Option<&T>) -> Value {
    v.map_or(Value::Null, json)
}

fn parse<T: DeserializeOwned>(s: &str) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))
}

fn parse_opt<T: DeserializeOwned>(s: Option<String>) -> rusqlite::Result<Option<T>> {
    s.as_deref().map(parse).transpose()
}

/// Brings `table` (restricted to rows like those in `old`) from `old` to
/// `new`: deletes vanished keys, writes new or changed rows.
fn sync(tx: &Transaction, t: &Table, old: &[Row], new: &[Row]) -> rusqlite::Result<()> {
    let key = |r: &Row| format!("{:?}", &r[..t.keys]);
    let old: HashMap<String, &Row> = old.iter().map(|r| (key(r), r)).collect();
    let new_keys: HashSet<String> = new.iter().map(key).collect();
    let mut delete = tx.prepare_cached(&format!(
        "DELETE FROM {} WHERE {}",
        t.name,
        t.cols[..t.keys]
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c} = ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(" AND ")
    ))?;
    for (k, row) in &old {
        if !new_keys.contains(k) {
            delete.execute(rusqlite::params_from_iter(&row[..t.keys]))?;
        }
    }
    let mut upsert = tx.prepare_cached(&upsert_sql(t))?;
    for row in new {
        if old.get(&key(row)).is_none_or(|o| *o != row) {
            upsert.execute(rusqlite::params_from_iter(row))?;
        }
    }
    Ok(())
}

fn upsert_sql(t: &Table) -> String {
    format!(
        "REPLACE INTO {} ({}) VALUES ({})",
        t.name,
        t.cols.join(", "),
        (1..=t.cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ")
    )
}

/// Replaces all of a virtual server's rows in `t` (for small tables that are
/// written as a whole).
fn replace_all(tx: &Transaction, t: &Table, vserver: u32, rows: &[Row]) -> rusqlite::Result<()> {
    tx.execute(&format!("DELETE FROM {} WHERE vserver = ?1", t.name), [vserver])?;
    let mut insert = tx.prepare_cached(&upsert_sql(t))?;
    for row in rows {
        insert.execute(rusqlite::params_from_iter(row))?;
    }
    Ok(())
}

fn group_rows(vs: u32, groups: &BTreeMap<u32, GroupInfo>) -> Vec<Row> {
    groups
        .values()
        // The bit set as is: all 64 bits, read back with `as u64`.
        .map(|g| vec![int(vs), int(g.id), text(&g.name), Value::Integer(g.permissions.0 as i64), int(g.talk_power), json(&g.icon)])
        .collect()
}

/// A virtual server's data as table rows. Channels that don't outlive a
/// restart (and channel group assignments in them) are left out.
fn server_rows(vs: u32, db: &Persisted) -> Vec<(&'static Table, Vec<Row>)> {
    let stored = |c: &ChannelId| db.channels.get(c).is_some_and(|c| c.lifetime == ChannelLifetime::Permanent);
    let settings = db.settings.as_ref().expect("settings exist once a server is open");
    vec![
        (
            &SERVER_SETTINGS,
            vec![vec![
                int(vs),
                text(&settings.name),
                text(&settings.description),
                int(settings.max_clients),
                int(settings.max_channels),
                int(settings.min_security_level),
                opt_json(settings.password.as_ref()),
                json(&settings.icon),
                int(settings.chat_history),
                int(db.default_channel),
                int(db.default_group),
                int(db.next_channel_id),
                int(db.next_ban_id),
                int(db.default_channel_group),
                int(db.channel_admin_group),
                int(settings.channel_files),
            ]],
        ),
        (
            &CHANNELS,
            db.channels
                .values()
                .filter(|c| stored(&c.id))
                .map(|c| {
                    vec![
                        int(vs),
                        int(c.id),
                        opt_int(c.parent),
                        text(&c.name),
                        text(&c.topic),
                        opt_json(c.password.as_ref()),
                        int(c.order),
                        json(&c.codec),
                        json(&c.icon),
                        int(c.needed_talk_power),
                        json(&c.access),
                        json(&c.style),
                        text(&c.description),
                    ]
                })
                .collect(),
        ),
        (&SERVER_GROUPS, group_rows(vs, &db.groups)),
        (&CHANNEL_GROUPS, group_rows(vs, &db.channel_groups)),
        (
            &USERS,
            db.users
                .iter()
                .map(|(uid, u)| vec![int(vs), text(uid), int(u.group), text(&u.last_nickname)])
                .collect(),
        ),
        (
            &CHANNEL_MEMBERS,
            db.channel_members
                .iter()
                .filter(|(ch, _)| stored(ch))
                .flat_map(|(ch, members)| {
                    members
                        .iter()
                        .map(move |(uid, m)| vec![int(vs), int(*ch), text(uid), int(m.group), text(&m.nickname)])
                })
                .collect(),
        ),
        (
            &PRIVILEGE_KEYS,
            db.privilege_keys
                .iter()
                .map(|k| {
                    vec![int(vs), text(&k.key), int(k.group), text(&k.description), text(&k.created_by), int(k.created_at)]
                })
                .collect(),
        ),
        (
            &BANS,
            db.bans
                .iter()
                .map(|b| {
                    vec![
                        int(vs),
                        int(b.id),
                        opt_text(b.uid.as_deref()),
                        opt_text(b.ip.as_deref()),
                        text(&b.nickname),
                        text(&b.reason),
                        text(&b.banned_by),
                        int(b.created_at),
                        opt_int(b.expires_at),
                    ]
                })
                .collect(),
        ),
        (
            &INVITES,
            db.invites
                .iter()
                .map(|i| {
                    vec![
                        int(vs),
                        text(&i.token),
                        text(&i.description),
                        text(&i.created_by),
                        int(i.created_at),
                        opt_int(i.expires_at),
                        opt_int(i.max_uses),
                        int(i.uses),
                    ]
                })
                .collect(),
        ),
        (&ADMITTED, db.admitted.iter().map(|uid| vec![int(vs), text(uid)]).collect()),
    ]
}

fn known_rows(vs: u32, known: &HashMap<String, KnownClientRecord>) -> Vec<Row> {
    known
        .iter()
        .map(|(uid, r)| {
            vec![
                int(vs),
                text(uid),
                text(&r.nickname),
                int(r.first_seen),
                int(r.last_seen),
                int(r.connections),
                text(&r.last_ip),
            ]
        })
        .collect()
}

fn instance_rows(data: &InstanceData) -> [(&'static Table, Vec<Row>); 3] {
    [
        (
            &VSERVERS,
            data.vservers
                .iter()
                .map(|e| vec![int(e.id), text(&e.slug), text(&e.name), int(e.enabled), json(&e.quota)])
                .collect(),
        ),
        (
            &INSTANCE_ADMINS,
            data.admins
                .iter()
                .map(|uid| vec![text(uid), text(data.admin_names.get(uid).map_or("", String::as_str))])
                .collect(),
        ),
        (
            &INSTANCE,
            vec![
                vec![text("next_id"), text(&data.next_id.to_string())],
                vec![text("instance_key"), json(&data.instance_key)],
                vec![text("instance_key_expires"), json(&data.instance_key_expires)],
                vec![text("settings"), json(&data.settings)],
            ],
        ),
    ]
}

struct Inner {
    conn: Connection,
    /// What was written last, per virtual server, to write only changes.
    servers: HashMap<u32, Persisted>,
    known: HashMap<u32, HashMap<String, KnownClientRecord>>,
    instance: Option<InstanceData>,
}

/// The open database. Loading happens at startup; saving on the background
/// writer thread.
pub struct Store {
    inner: Mutex<Inner>,
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let created = !path.exists();
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        #[cfg(unix)]
        if created {
            use std::os::unix::fs::PermissionsExt;
            // Holds password hashes and admin keys.
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        // WAL: readers never block the writer, and a crash can't corrupt the file.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        let version: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE name = 'schema_version'", [], |r| r.get(0))
            .optional()?;
        match version.map(|v| v.parse::<i64>()) {
            None => {
                conn.execute(
                    "INSERT INTO meta (name, value) VALUES ('schema_version', ?1)",
                    [SCHEMA_VERSION.to_string()],
                )?;
            }
            Some(Ok(v)) if v <= SCHEMA_VERSION => migrate(&conn, v)?,
            Some(v) => anyhow::bail!(
                "{} stammt von einer neueren Server-Version (Schema {v:?}); bitte den Server aktualisieren",
                path.display()
            ),
        }
        Ok(Self {
            inner: Mutex::new(Inner {
                conn,
                servers: HashMap::new(),
                known: HashMap::new(),
                instance: None,
            }),
        })
    }

    #[cfg(test)]
    fn conn_for_test(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.lock()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn load_instance(&self) -> anyhow::Result<Option<InstanceData>> {
        let mut inner = self.lock();
        let conn = &inner.conn;
        let values: HashMap<String, String> = conn
            .prepare("SELECT name, value FROM instance")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(next_id) = values.get("next_id") else {
            return Ok(None);
        };
        let vservers = conn
            .prepare("SELECT id, slug, name, enabled, quota FROM vservers ORDER BY id")?
            .query_map([], |r| {
                Ok(VServerEntry {
                    id: r.get(0)?,
                    slug: r.get(1)?,
                    name: r.get(2)?,
                    enabled: r.get(3)?,
                    quota: parse(&r.get::<_, String>(4)?)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut data = InstanceData::new(vservers.first().cloned().context("no virtual servers in the database")?);
        data.vservers = vservers;
        data.next_id = next_id.parse()?;
        for row in conn
            .prepare("SELECT uid, name FROM instance_admins")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        {
            let (uid, name) = row?;
            data.admins.insert(uid.clone());
            if !name.is_empty() {
                data.admin_names.insert(uid, name);
            }
        }
        let get = |name: &str| values.get(name).map(String::as_str).unwrap_or("null");
        data.instance_key = serde_json::from_str(get("instance_key"))?;
        data.instance_key_expires = serde_json::from_str(get("instance_key_expires"))?;
        if let Ok(s) = serde_json::from_str::<InstanceSettings>(get("settings")) {
            data.settings = s;
        }
        inner.instance = Some(data.clone());
        Ok(Some(data))
    }

    pub fn save_instance(&self, data: &InstanceData) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let tx = inner.conn.transaction()?;
        let old = inner.instance.as_ref().map(instance_rows);
        for (i, (table, rows)) in instance_rows(data).iter().enumerate() {
            let old_rows = match &old {
                Some(o) => o[i].1.clone(),
                None => {
                    tx.execute(&format!("DELETE FROM {}", table.name), [])?;
                    Vec::new()
                }
            };
            sync(&tx, table, &old_rows, rows)?;
        }
        tx.commit()?;
        inner.instance = Some(data.clone());
        Ok(())
    }

    /// A virtual server's data, `None` if it has never been saved.
    pub fn load_vserver(&self, vs: u32) -> anyhow::Result<Option<Persisted>> {
        let mut inner = self.lock();
        let Some(db) = load_vserver(&inner.conn, vs)? else {
            return Ok(None);
        };
        inner.servers.insert(vs, db.clone());
        Ok(Some(db))
    }

    pub fn save_vserver(&self, vs: u32, db: &Persisted) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let tx = inner.conn.transaction()?;
        let new = server_rows(vs, db);
        match inner.servers.get(&vs) {
            Some(old) => {
                for ((table, old_rows), (_, new_rows)) in server_rows(vs, old).iter().zip(&new) {
                    sync(&tx, table, old_rows, new_rows)?;
                }
            }
            // Nothing known about what is stored: replace it all.
            None => {
                for (table, rows) in &new {
                    replace_all(&tx, table, vs, rows)?;
                }
            }
        }
        tx.commit()?;
        inner.servers.insert(vs, db.clone());
        Ok(())
    }

    pub fn load_history(&self, vs: u32) -> anyhow::Result<ChatHistory> {
        let inner = self.lock();
        let mut history = ChatHistory::default();
        let mut stmt = inner.conn.prepare(
            "SELECT channel, from_name, from_uid, body, time_ms, attachment, msg_id, edited, removed_by
             FROM chat_messages WHERE vserver = ?1 ORDER BY seq",
        )?;
        let rows = stmt.query_map([vs], |r| {
            Ok((
                r.get::<_, Option<u32>>(0)?,
                HistoryEntry {
                    from_name: r.get(1)?,
                    from_uid: r.get(2)?,
                    text: r.get(3)?,
                    time_ms: r.get(4)?,
                    attachment: parse_opt(r.get(5)?)?,
                    id: r.get::<_, i64>(6)? as u64,
                    edited: r.get(7)?,
                    removed_by: r.get(8)?,
                },
            ))
        })?;
        for row in rows {
            let (channel, entry) = row?;
            match channel {
                None => history.server.push_back(entry),
                Some(c) => history.channels.entry(c).or_default().push_back(entry),
            }
        }
        Ok(history)
    }

    /// The history is small (a few MiB at most) and written as a whole.
    pub fn save_history(&self, vs: u32, history: &ChatHistory) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let tx = inner.conn.transaction()?;
        replace_all(&tx, &CHAT_MESSAGES, vs, &history_rows(vs, history))?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_known(&self, vs: u32) -> anyhow::Result<HashMap<String, KnownClientRecord>> {
        let mut inner = self.lock();
        let known: HashMap<String, KnownClientRecord> = inner
            .conn
            .prepare(
                "SELECT uid, nickname, first_seen, last_seen, connections, last_ip FROM known_clients WHERE vserver = ?1",
            )?
            .query_map([vs], |r| {
                Ok((
                    r.get(0)?,
                    KnownClientRecord {
                        nickname: r.get(1)?,
                        first_seen: r.get(2)?,
                        last_seen: r.get(3)?,
                        connections: r.get(4)?,
                        last_ip: r.get(5)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        inner.known.insert(vs, known.clone());
        Ok(known)
    }

    pub fn save_known(&self, vs: u32, known: &HashMap<String, KnownClientRecord>) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let tx = inner.conn.transaction()?;
        let new = known_rows(vs, known);
        match inner.known.get(&vs) {
            Some(old) => sync(&tx, &KNOWN_CLIENTS, &known_rows(vs, old), &new)?,
            None => replace_all(&tx, &KNOWN_CLIENTS, vs, &new)?,
        }
        tx.commit()?;
        inner.known.insert(vs, known.clone());
        Ok(())
    }

    /// Files shared in the chat, oldest first.
    pub fn load_chat_files(&self, vs: u32) -> anyhow::Result<VecDeque<StoredFile>> {
        let inner = self.lock();
        let files = inner
            .conn
            .prepare("SELECT id, name, size, image, uploaded_at FROM chat_files WHERE vserver = ?1 ORDER BY seq")?
            .query_map([vs], |r| {
                Ok(StoredFile {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    size: r.get(2)?,
                    image: r.get(3)?,
                    uploaded_at: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(files)
    }

    pub fn save_chat_files(&self, vs: u32, files: &[StoredFile]) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let tx = inner.conn.transaction()?;
        replace_all(&tx, &CHAT_FILES, vs, &chat_file_rows(vs, files))?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_channel_files(&self, vs: u32) -> anyhow::Result<Vec<ChannelFileEntry>> {
        let inner = self.lock();
        let entries = inner
            .conn
            .prepare(
                "SELECT id, channel, parent, name, folder, size, blob, sha256, uploader_uid, uploader_name, uploaded_at
                 FROM channel_files WHERE vserver = ?1",
            )?
            .query_map([vs], |r| {
                Ok(ChannelFileEntry {
                    id: r.get(0)?,
                    channel: r.get(1)?,
                    parent: r.get(2)?,
                    name: r.get(3)?,
                    folder: r.get(4)?,
                    size: r.get(5)?,
                    blob: r.get(6)?,
                    sha256: r.get(7)?,
                    uploader_uid: r.get(8)?,
                    uploader_name: r.get(9)?,
                    uploaded_at: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(entries)
    }

    pub fn save_channel_files(&self, vs: u32, entries: &[ChannelFileEntry]) -> anyhow::Result<()> {
        let rows: Vec<Row> = entries
            .iter()
            .map(|e| {
                vec![
                    int(vs),
                    int(e.id),
                    int(e.channel),
                    opt_int(e.parent),
                    text(&e.name),
                    int(e.folder),
                    int(e.size),
                    text(&e.blob),
                    text(&e.sha256),
                    text(&e.uploader_uid),
                    text(&e.uploader_name),
                    int(e.uploaded_at),
                ]
            })
            .collect();
        let mut inner = self.lock();
        let tx = inner.conn.transaction()?;
        replace_all(&tx, &CHANNEL_FILES, vs, &rows)?;
        tx.commit()?;
        Ok(())
    }

    /// Erases everything stored about a deleted virtual server.
    pub fn erase_vserver(&self, vs: u32) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let tx = inner.conn.transaction()?;
        for t in [
            &CHANNELS,
            &SERVER_GROUPS,
            &CHANNEL_GROUPS,
            &USERS,
            &CHANNEL_MEMBERS,
            &PRIVILEGE_KEYS,
            &BANS,
            &INVITES,
            &ADMITTED,
            &SERVER_SETTINGS,
            &CHANNEL_FILES,
            &KNOWN_CLIENTS,
            &CHAT_MESSAGES,
            &CHAT_FILES,
        ] {
            replace_all(&tx, t, vs, &[])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Writes everything of one virtual server at once (for importing old data).
    pub fn import_vserver(
        &self,
        vs: u32,
        db: &Persisted,
        history: &ChatHistory,
        known: &HashMap<String, KnownClientRecord>,
        files: &[StoredFile],
    ) -> anyhow::Result<()> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let tx = inner.conn.transaction()?;
        for (table, rows) in server_rows(vs, db) {
            replace_all(&tx, table, vs, &rows)?;
        }
        replace_all(&tx, &CHAT_MESSAGES, vs, &history_rows(vs, history))?;
        replace_all(&tx, &KNOWN_CLIENTS, vs, &known_rows(vs, known))?;
        replace_all(&tx, &CHAT_FILES, vs, &chat_file_rows(vs, files))?;
        tx.commit()?;
        inner.servers.insert(vs, db.clone());
        inner.known.insert(vs, known.clone());
        Ok(())
    }
}

fn history_rows(vs: u32, history: &ChatHistory) -> Vec<Row> {
    let all = history
        .server
        .iter()
        .map(|e| (None, e))
        .chain(history.channels.iter().flat_map(|(c, q)| q.iter().map(move |e| (Some(*c), e))));
    let mut entries: Vec<(Option<u32>, &HistoryEntry)> = all.collect();
    // Oldest first, so loading keeps every queue in order.
    entries.sort_by_key(|(_, e)| e.time_ms);
    entries
        .into_iter()
        .enumerate()
        .map(|(seq, (channel, e))| {
            vec![
                int(vs),
                int(seq),
                opt_int(channel),
                text(&e.from_name),
                text(&e.from_uid),
                text(&e.text),
                int(e.time_ms),
                opt_json(e.attachment.as_ref()),
                Value::Integer(e.id as i64),
                int(e.edited),
                opt_text(e.removed_by.as_deref()),
            ]
        })
        .collect()
}

fn chat_file_rows(vs: u32, files: &[StoredFile]) -> Vec<Row> {
    files
        .iter()
        .enumerate()
        .map(|(seq, f)| vec![int(vs), text(&f.id), int(seq), text(&f.name), int(f.size), int(f.image), int(f.uploaded_at)])
        .collect()
}

fn load_groups(conn: &Connection, table: &str, vs: u32) -> rusqlite::Result<BTreeMap<u32, GroupInfo>> {
    conn.prepare(&format!("SELECT id, name, permissions, talk_power, icon FROM {table} WHERE vserver = ?1"))?
        .query_map([vs], |r| {
            let id: u32 = r.get(0)?;
            Ok((
                id,
                GroupInfo {
                    id,
                    name: r.get(1)?,
                    permissions: Permissions(r.get::<_, i64>(2)? as u64),
                    talk_power: r.get(3)?,
                    icon: parse(&r.get::<_, String>(4)?)?,
                },
            ))
        })?
        .collect()
}

fn load_vserver(conn: &Connection, vs: u32) -> anyhow::Result<Option<Persisted>> {
    let Some(mut db) = conn
        .query_row(
            "SELECT name, description, max_clients, max_channels, min_security_level, password, icon, chat_history,
                    default_channel, default_group, next_channel_id, next_ban_id, default_channel_group, channel_admin_group,
                    channel_files
             FROM server_settings WHERE vserver = ?1",
            [vs],
            |r| {
                let mut db = Persisted::fresh();
                db.settings = Some(StoredSettings {
                    name: r.get(0)?,
                    description: r.get(1)?,
                    max_clients: r.get(2)?,
                    max_channels: r.get(3)?,
                    min_security_level: r.get(4)?,
                    password: parse_opt(r.get(5)?)?,
                    icon: parse(&r.get::<_, String>(6)?)?,
                    chat_history: r.get(7)?,
                    channel_files: r.get(14)?,
                });
                db.default_channel = r.get(8)?;
                db.default_group = r.get(9)?;
                db.next_channel_id = r.get(10)?;
                db.next_ban_id = r.get(11)?;
                db.default_channel_group = r.get(12)?;
                db.channel_admin_group = r.get(13)?;
                Ok(db)
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    db.channels = conn
        .prepare(
            "SELECT id, parent, name, topic, password, sort_order, codec, icon, needed_talk_power, access, style, description
             FROM channels WHERE vserver = ?1",
        )?
        .query_map([vs], |r| {
            let id: u32 = r.get(0)?;
            Ok((
                id,
                StoredChannel {
                    id,
                    parent: r.get(1)?,
                    name: r.get(2)?,
                    topic: r.get(3)?,
                    password: parse_opt(r.get(4)?)?,
                    order: r.get(5)?,
                    codec: parse(&r.get::<_, String>(6)?)?,
                    icon: parse(&r.get::<_, String>(7)?)?,
                    needed_talk_power: r.get(8)?,
                    access: parse(&r.get::<_, String>(9)?)?,
                    lifetime: ChannelLifetime::Permanent,
                    style: parse::<Option<ChannelStyle>>(&r.get::<_, String>(10)?)?.unwrap_or_default(),
                    description: r.get(11)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    db.groups = load_groups(conn, "server_groups", vs)?;
    db.channel_groups = load_groups(conn, "channel_groups", vs)?;
    db.users = conn
        .prepare("SELECT uid, group_id, last_nickname FROM users WHERE vserver = ?1")?
        .query_map([vs], |r| {
            Ok((
                r.get(0)?,
                StoredUser {
                    group: r.get(1)?,
                    last_nickname: r.get(2)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    db.channel_members = HashMap::new();
    for row in conn
        .prepare("SELECT channel, uid, group_id, nickname FROM channel_members WHERE vserver = ?1")?
        .query_map([vs], |r| {
            Ok((
                r.get::<_, u32>(0)?,
                r.get::<_, String>(1)?,
                ChannelMembership {
                    group: r.get(2)?,
                    nickname: r.get(3)?,
                },
            ))
        })?
    {
        let (channel, uid, m) = row?;
        db.channel_members.entry(channel).or_default().insert(uid, m);
    }
    db.privilege_keys = conn
        .prepare(
            "SELECT token, group_id, description, created_by, created_at FROM privilege_keys
             WHERE vserver = ?1 ORDER BY created_at, token",
        )?
        .query_map([vs], |r| {
            Ok(PrivilegeKey {
                key: r.get(0)?,
                group: r.get(1)?,
                description: r.get(2)?,
                created_by: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    db.bans = conn
        .prepare(
            "SELECT id, uid, ip, nickname, reason, banned_by, created_at, expires_at FROM bans
             WHERE vserver = ?1 ORDER BY id",
        )?
        .query_map([vs], |r| {
            Ok(Ban {
                id: r.get(0)?,
                uid: r.get(1)?,
                ip: r.get(2)?,
                nickname: r.get(3)?,
                reason: r.get(4)?,
                banned_by: r.get(5)?,
                created_at: r.get(6)?,
                expires_at: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    db.invites = conn
        .prepare(
            "SELECT token, description, created_by, created_at, expires_at, max_uses, uses FROM invites
             WHERE vserver = ?1 ORDER BY created_at, token",
        )?
        .query_map([vs], |r| {
            Ok(Invite {
                token: r.get(0)?,
                description: r.get(1)?,
                created_by: r.get(2)?,
                created_at: r.get(3)?,
                expires_at: r.get(4)?,
                max_uses: r.get(5)?,
                uses: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    db.admitted = conn
        .prepare("SELECT uid FROM admitted WHERE vserver = ?1")?
        .query_map([vs], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(db))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("foxwave-db-{}", hex::encode(rand::random::<[u8; 6]>())));
        std::fs::create_dir_all(&dir).unwrap();
        (Store::open(&dir.join(DB_FILE)).unwrap(), dir)
    }

    fn back_again(store: &Store) -> Persisted {
        store.load_vserver(7).unwrap().unwrap()
    }

    #[test]
    fn server_data_round_trips() {
        let (store, dir) = temp_db();
        let mut db = Persisted::fresh();
        db.settings = Some(StoredSettings {
            name: "Test".into(),
            description: "Hallo".into(),
            max_clients: 10,
            max_channels: 20,
            min_security_level: 8,
            password: Some(crate::persist::ServerPassword::new("pw")),
            icon: foxwave_protocol::Icon::Default,
            chat_history: true,
            channel_files: true,
        });
        db.users.insert("u1".into(), StoredUser { group: 1, last_nickname: "anna".into() });
        db.channel_members.entry(1).or_default().insert(
            "u1".into(),
            ChannelMembership { group: 1, nickname: "anna".into() },
        );
        db.admitted.insert("u2".into());
        store.save_vserver(7, &db).unwrap();

        // Changes are written row by row.
        db.users.remove("u1");
        db.users.insert("u3".into(), StoredUser { group: 2, last_nickname: "bert".into() });
        db.channels.get_mut(&1).unwrap().name = "Halle".into();
        store.save_vserver(7, &db).unwrap();

        let fresh = Store::open(&dir.join(DB_FILE)).unwrap();
        let back = fresh.load_vserver(7).unwrap().unwrap();
        assert_eq!(back.users.keys().collect::<Vec<_>>(), vec!["u3"]);
        assert_eq!(back.channels[&1].name, "Halle");
        assert_eq!(back.channel_members[&1]["u1"].nickname, "anna");
        assert!(back.admitted.contains("u2"));
        assert_eq!(back.groups.len(), db.groups.len());
        assert_eq!(back.groups[&crate::persist::GROUP_ADMIN].permissions, Permissions::ALL);
        assert!(matches!(back.settings.unwrap().password, Some(crate::persist::ServerPassword::Argon2(_))));
        assert!(fresh.load_vserver(8).unwrap().is_none());

        // Erasing one server leaves nothing of it and doesn't touch others.
        fresh.save_vserver(8, &back_again(&fresh)).unwrap();
        fresh.erase_vserver(7).unwrap();
        assert!(fresh.load_vserver(7).unwrap().is_none());
        assert!(fresh.load_vserver(8).unwrap().is_some());
        let inner = fresh.conn_for_test();
        let tables: Vec<String> = inner
            .conn
            .prepare("SELECT m.name FROM sqlite_master m, pragma_table_info(m.name) c WHERE m.type = 'table' AND c.name = 'vserver'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(tables.len(), 14, "erase_vserver covers every table with server data");
        for t in tables {
            let left: i64 = inner
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {t} WHERE vserver = 7"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(left, 0, "{t}");
        }
        drop(inner);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_old_file_name_is_taken_over_with_recent_changes() {
        let dir = std::env::temp_dir().join(format!("foxwave-db-{}", hex::encode(rand::random::<[u8; 6]>())));
        std::fs::create_dir_all(&dir).unwrap();
        let old = Store::open(&dir.join(OLD_DB_FILE)).unwrap();
        old.conn_for_test().conn.execute("INSERT INTO meta VALUES ('probe', 'da')", []).unwrap();
        // As after a crash: the change is only in the WAL file.
        for suffix in ["", "-wal"] {
            std::fs::copy(dir.join(format!("{OLD_DB_FILE}{suffix}")), dir.join(format!("copy{suffix}"))).unwrap();
        }
        assert!(std::fs::metadata(dir.join("copy-wal")).unwrap().len() > 0);
        drop(old);
        for suffix in ["", "-wal"] {
            std::fs::rename(dir.join(format!("copy{suffix}")), dir.join(format!("{OLD_DB_FILE}{suffix}"))).unwrap();
        }
        adopt_old_file(&dir).unwrap();
        assert!(!dir.join(OLD_DB_FILE).exists());
        let store = Store::open(&dir.join(DB_FILE)).unwrap();
        let probe: String = store
            .conn_for_test()
            .conn
            .query_row("SELECT value FROM meta WHERE name = 'probe'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(probe, "da");
        // Nothing to do the second time.
        adopt_old_file(&dir).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_1_is_upgraded() {
        let dir = std::env::temp_dir().join(format!("foxwave-db-{}", hex::encode(rand::random::<[u8; 6]>())));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(DB_FILE);
        {
            // The chat table as version 0.21.0 created it.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (name TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta VALUES ('schema_version', '1');
                 CREATE TABLE chat_messages (vserver INTEGER NOT NULL, seq INTEGER NOT NULL, channel INTEGER,
                     from_name TEXT NOT NULL, from_uid TEXT NOT NULL, body TEXT NOT NULL, time_ms INTEGER NOT NULL,
                     attachment TEXT, PRIMARY KEY (vserver, seq));
                 INSERT INTO chat_messages VALUES (1, 0, NULL, 'a', 'u', 'hallo', 5, NULL);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let h = store.load_history(1).unwrap();
        assert_eq!((h.server[0].text.as_str(), h.server[0].id), ("hallo", 0));
        let version: String = store
            .conn_for_test()
            .conn
            .query_row("SELECT value FROM meta WHERE name = 'schema_version'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION.to_string());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_3_channels_get_the_plain_look() {
        let dir = std::env::temp_dir().join(format!("foxwave-db-{}", hex::encode(rand::random::<[u8; 6]>())));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DB_FILE)).unwrap();
        // The channel table as 1.0.0-beta.4 created it.
        conn.execute_batch(
            "CREATE TABLE channels (vserver INTEGER NOT NULL, id INTEGER NOT NULL, parent INTEGER, name TEXT NOT NULL,
                 topic TEXT NOT NULL, password TEXT, sort_order INTEGER NOT NULL, codec TEXT NOT NULL, icon TEXT NOT NULL,
                 needed_talk_power INTEGER NOT NULL, access TEXT NOT NULL, PRIMARY KEY (vserver, id));
             INSERT INTO channels VALUES (1, 1, NULL, 'Lobby', 't', NULL, 0, '{}', '{}', 0, '{}');",
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE server_groups (id INTEGER NOT NULL, permissions INTEGER NOT NULL);",
        )
        .unwrap();
        migrate(&conn, 3).unwrap();
        let (style, description): (String, String) =
            conn.query_row("SELECT style, description FROM channels", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(serde_json::from_str::<Option<ChannelStyle>>(&style).unwrap(), None);
        assert_eq!(description, "");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_4_groups_keep_their_rank() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE server_groups (id INTEGER NOT NULL, permissions INTEGER NOT NULL);
             INSERT INTO server_groups VALUES (1, -1), (2, 131079), (3, 131075);",
        )
        .unwrap();
        migrate(&conn, 4).unwrap();
        let mut rows = conn.prepare("SELECT permissions FROM server_groups ORDER BY id").unwrap();
        let after: Vec<u64> = rows.query_map([], |r| r.get::<_, i64>(0)).unwrap().map(|p| p.unwrap() as u64).collect();
        let sub = Permissions::CREATE_TEMPORARY_SUBCHANNEL.0;
        assert_eq!(after, [u64::MAX, 131079 | sub, 131075]);
    }

    #[test]
    fn history_keeps_order_per_channel() {
        let (store, dir) = temp_db();
        let entry = |t: u64| HistoryEntry {
            id: t * 10,
            edited: t == 4,
            removed_by: None,
            from_name: "a".into(),
            from_uid: "u".into(),
            text: format!("m{t}"),
            time_ms: t,
            attachment: None,
        };
        let mut h = ChatHistory::default();
        h.server.extend([entry(1), entry(4)]);
        h.channels.entry(3).or_default().extend([entry(2), entry(3)]);
        store.save_history(1, &h).unwrap();
        let back = store.load_history(1).unwrap();
        assert_eq!(back.server.iter().map(|e| e.time_ms).collect::<Vec<_>>(), vec![1, 4]);
        assert_eq!(back.channels[&3].iter().map(|e| e.time_ms).collect::<Vec<_>>(), vec![2, 3]);
        assert!(back.server[1].edited && back.server[1].id == 40);
        assert!(store.load_history(2).unwrap().server.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
