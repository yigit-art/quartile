//! Reading tables from a PostgreSQL server.
use crate::ast::Part;
use crate::database::{binary, different, shorter, sql};
use crate::date;
use crate::parallel;
use crate::table::Table;
use crate::text::Reader;
use crate::types::*;
use crate::web;
use postgres::config::{Host, SslMode};
use postgres::{Client, Config, IsolationLevel, NoTls, Transaction};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use std::error::Error;
use std::io::BufRead;
use std::sync::Arc;
use std::time::Duration;
use tokio_postgres_rustls::MakeRustlsConnect;

pub fn read(address: &str, part: &Part) -> Result<Table, String> {
    let mut client = connect(address)?;
    let mut work = start(&mut client).map_err(explain)?;
    let names = match part {
        Part::Query(_) => Vec::new(),
        _ => tables(&mut work).map_err(explain)?,
    };
    let sql = shorter(sql(part, &names)?);
    let columns = work.prepare(&sql).map_err(explain)?;
    let columns = columns.columns();
    if columns.is_empty() {
        return Err("the query gives no columns".into());
    }
    let titles: Vec<&str> = columns.iter().map(|c| c.name()).collect();
    different(&titles)?;
    let kinds = columns.iter().map(|c| match c.type_().name() {
        "bytea" => Err(binary(c.name())),
        "bool" => Ok(Kind::Bool),
        "int2" | "int4" | "int8" | "oid" => Ok(Kind::Int),
        "float4" | "float8" | "numeric" => Ok(Kind::Float),
        "date" => Ok(Kind::Date),
        "timestamp" | "timestamptz" => Ok(Kind::Time),
        _ => Ok(Kind::Text),
    });
    let kinds = kinds.collect::<Result<Vec<Kind>, String>>()?;
    let mut made: Vec<Column> = kinds.iter().map(|k| Column::new(*k)).collect();

    let broken = |e: std::io::Error| match e.downcast::<postgres::Error>() {
        Ok(e) => explain(e),
        Err(e) => format!("the connection ended: {e}"),
    };
    // This sends every value as text, whatever its type, and is the fastest way.
    let mut rows = work.copy_out(&format!("copy ({sql}\n) to stdout")).map_err(explain)?;
    let (mut blocks, mut block, mut count) = (Vec::new(), Vec::new(), 0);
    loop {
        let more = rows.read_until(b'\n', &mut block).map_err(broken)? > 0;
        count += more as usize;
        if block.len() > BLOCK || !more {
            blocks.push(std::mem::take(&mut block));
        }
        if blocks.len() == 2 * parallel::cores() || !more {
            let parts = parallel::each(std::mem::take(&mut blocks), |b| read_block(&b, &kinds));
            for part in parts {
                for (column, new) in made.iter_mut().zip(part?) {
                    column.values.extend(new.values);
                    column.times.extend(new.times);
                }
            }
        }
        if !more {
            break;
        }
    }
    drop(rows);
    let (mut schema, mut all) = (Vec::new(), Vec::new());
    for (name, column) in titles.iter().zip(made) {
        let (base, values) = column.finish();
        let missing = values.iter().filter(|v| base.is_missing(**v)).count();
        let ty = Ty { base, maybe: missing > 0 };
        let seen = Some((missing, count));
        schema.push(Field { name: name.to_string(), ty, seen, origin: None });
        all.push(Arc::new(values));
    }
    Ok(Table { schema: Arc::new(schema), columns: all, rows: count, large: None })
}

/// Bytes of rows that one thread reads at a time.
const BLOCK: usize = 2 << 20;

fn read_block(block: &[u8], kinds: &[Kind]) -> Result<Vec<Column>, String> {
    let rows = std::str::from_utf8(block).map_err(|_| "the server did not send UTF-8 text")?;
    let mut columns: Vec<Column> = kinds.iter().map(|k| Column::new(*k)).collect();
    for row in rows.split_terminator('\n') {
        for (column, value) in columns.iter_mut().zip(row.split('\t')) {
            column.add(value);
        }
    }
    Ok(columns)
}

/// The names of the tables, for suggestions.
pub fn names(address: &str) -> Vec<String> {
    let Ok(mut client) = connect(address) else { return Vec::new() };
    let names = start(&mut client).and_then(|mut work| tables(&mut work));
    names.unwrap_or_default().into_iter().map(|n| n.0).collect()
}

fn connect(address: &str) -> Result<Client, String> {
    let mut config: Config = address.parse().map_err(|_| {
        "this is not a complete address; write it as postgres://user@host/database".to_string()
    })?;
    if config.get_password().is_some() {
        return Err("a password does not belong in a script. Leave it out of the address, and \
                    set the environment variable PGPASSWORD"
            .into());
    }
    if let Some(password) = std::env::var_os("PGPASSWORD") {
        config.password(password.to_string_lossy().as_bytes());
    }
    if config.get_connect_timeout().is_none() {
        config.connect_timeout(Duration::from_secs(15));
    }
    config.application_name("quartile");
    // On this computer nobody is in between, and most servers there have no
    // certificate that could be checked.
    let here = |host: &Host| match host {
        Host::Tcp(name) => ["localhost", "127.0.0.1", "::1"].contains(&name.as_str()),
        #[cfg(unix)]
        Host::Unix(_) => true,
    };
    let said = address.contains("sslmode=");
    let plain = match config.get_ssl_mode() {
        SslMode::Disable => true,
        _ => !said && config.get_hosts().iter().all(here),
    };
    let client = if plain {
        config.ssl_mode(SslMode::Disable).connect(NoTls)
    } else {
        config.ssl_mode(SslMode::Require).connect(MakeRustlsConnect::new(security()?))
    };
    client.map_err(|e| {
        let message = explain(e);
        if message.contains("password missing") {
            return "the server asks for a password; set the environment variable PGPASSWORD"
                .into();
        }
        let add = if message.contains("does not support TLS") {
            "; if nobody else can listen on the way to it, add ?sslmode=disable to the address"
        } else if message.contains("certificate") {
            "; PGSSLROOTCERT can name a file with the certificate that the server's comes from"
        } else {
            ""
        };
        message + add
    })
}

fn security() -> Result<rustls::ClientConfig, String> {
    let Some(file) = std::env::var_os("PGSSLROOTCERT").filter(|f| !f.is_empty()) else {
        return web::security();
    };
    let broken = |e: &dyn std::fmt::Display| format!("cannot use the file in PGSSLROOTCERT: {e}");
    let mut roots = rustls::RootCertStore::empty();
    for one in CertificateDer::pem_file_iter(file).map_err(|e| broken(&e))? {
        roots.add(one.map_err(|e| broken(&e))?).map_err(|e| broken(&e))?;
    }
    #[allow(deprecated)]
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(ring);
    let config = config.with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
    Ok(config.with_root_certificates(roots).with_no_client_auth())
}

/// Everything happens in a transaction that cannot change anything.
fn start(client: &mut Client) -> Result<Transaction<'_>, postgres::Error> {
    let work = client.build_transaction().read_only(true);
    let mut work = work.isolation_level(IsolationLevel::RepeatableRead).start()?;
    work.batch_execute("set local timezone = 'UTC'; set local datestyle = 'ISO'")?;
    Ok(work)
}

/// Tables that need no schema in front have only their own name.
fn tables(work: &mut Transaction) -> Result<Vec<(String, String)>, postgres::Error> {
    let rows = work.query(
        "select case when pg_table_is_visible(c.oid) then relname::text
                     else nspname || '.' || relname end,
                quote_ident(nspname) || '.' || quote_ident(relname)
         from pg_class c join pg_namespace n on n.oid = relnamespace
         where relkind in ('r', 'v', 'm', 'f', 'p') and not relispartition
           and nspname not in ('pg_catalog', 'information_schema') and nspname !~ '^pg_t'
         order by 1",
        &[],
    )?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

fn explain(e: postgres::Error) -> String {
    if let Some(e) = e.as_db_error() {
        return match e.message() {
            m if m.contains("multiple commands") => "write one query, not several".into(),
            m => m.to_string(),
        };
    }
    let mut message = e.to_string();
    let mut inner = e.source();
    while let Some(e) = inner {
        if !message.contains(&e.to_string()) {
            message += &format!(": {e}");
        }
        inner = e.source();
    }
    message
}

#[derive(Clone, Copy)]
enum Kind {
    Int,
    Float,
    Bool,
    Date,
    /// A day with a time.
    Time,
    Text,
}

struct Column {
    kind: Kind,
    values: Vec<i64>,
    /// Times, until it is clear whether all of them are midnight.
    times: Vec<Option<String>>,
    texts: Reader,
}

impl Column {
    fn new(kind: Kind) -> Column {
        Column { kind, values: Vec::new(), times: Vec::new(), texts: Reader::default() }
    }

    /// Adds a value in PostgreSQL's text form.
    fn add(&mut self, value: &str) {
        let here = value != "\\N";
        self.values.push(match self.kind {
            Kind::Int => value.parse().unwrap_or(MISSING),
            // "NaN" and "Infinity" are read too.
            Kind::Float => (value.parse().unwrap_or(f64::NAN) + 0.0).to_bits() as i64,
            Kind::Bool if here => (value == "t") as i64,
            // Infinite dates and those before year 1 have no place here.
            Kind::Date => date::parse(value).unwrap_or(MISSING),
            Kind::Text if here && value.contains('\\') => self.texts.intern(&plain(value)),
            Kind::Text if here => self.texts.intern(value),
            Kind::Time => {
                let time = here.then(|| value.strip_suffix("+00").unwrap_or(value).to_string());
                return self.times.push(time);
            }
            Kind::Bool | Kind::Text => MISSING,
        });
    }

    fn finish(mut self) -> (Base, Vec<i64>) {
        let base = match self.kind {
            Kind::Int => Base::Int,
            Kind::Float => Base::Float,
            Kind::Bool => Base::Bool,
            Kind::Date => Base::Date,
            Kind::Text => Base::Str,
            Kind::Time => {
                let day = |t: &String| t.strip_suffix(" 00:00:00").and_then(date::parse);
                let (base, times) = (Base::Date, self.times.iter());
                let days = times.map(|t| t.as_ref().map_or(Some(MISSING), day)).collect();
                if let Some(days) = days {
                    return (base, days);
                }
                for time in &self.times {
                    let id = time.as_ref().map_or(MISSING, |t| self.texts.intern(t));
                    self.values.push(id);
                }
                Base::Str
            }
        };
        (base, self.values)
    }
}

/// Undoes the backslashes of `copy`.
fn plain(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some('b') => '\u{8}',
                Some('f') => '\u{c}',
                Some('v') => '\u{b}',
                Some(c) => c,
                None => '\\',
            },
            c => c,
        });
    }
    out
}
