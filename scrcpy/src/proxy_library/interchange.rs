use std::path::Path;

use super::Proxy;
use percent_encoding::percent_decode_str;

type Row = (usize, Result<Proxy, &'static str>);

const FIELDS: [&str; 8] = [
    "name", "group", "kind", "host", "port", "username", "password", "expires",
];

fn has_csv_header(input: &str) -> bool {
    input
        .trim_start_matches('\u{feff}')
        .lines()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| {
            let columns = line
                .split(',')
                .map(|column| column.trim().trim_matches('"').to_ascii_lowercase())
                .collect::<Vec<_>>();
            let contains = |names: &[&str]| {
                columns
                    .iter()
                    .any(|column| names.contains(&column.as_str()))
            };
            contains(&["proxy", "url"])
                || contains(&["host", "address", "ip"]) && contains(&["port"])
        })
}

pub(super) fn paste_uses_csv(input: &str) -> bool {
    has_csv_header(input)
        || input
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .is_some_and(|line| line.contains(',') && parse(line).is_err())
}

pub(super) fn read(input: &str, csv: bool) -> Vec<Row> {
    let input = input.trim_start_matches('\u{feff}');
    if csv {
        csv_rows(input)
    } else {
        input
            .lines()
            .enumerate()
            .filter_map(|(line, value)| {
                let value = value.trim();
                (!value.is_empty() && !value.starts_with('#')).then(|| (line + 1, parse(value)))
            })
            .collect()
    }
}

fn parse(value: &str) -> Result<Proxy, &'static str> {
    let error = "Expected a proxy URL, host:port, or host:port:user:password.";
    let plain = if let Some(address) = value.strip_prefix('[') {
        address.split_once("]:")
    } else {
        value.split_once(':')
    };
    let explicit_scheme = value.split_once("://").is_some_and(|(scheme, _)| {
        scheme.bytes().all(|b| {
            b.is_ascii_alphabetic() || b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.')
        })
    });
    let numeric_port = plain.is_some_and(|(_, tail)| {
        let port = tail.split(':').next().unwrap_or_default().trim();
        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
    });
    if explicit_scheme || value.contains('@') && !numeric_port {
        let address = if explicit_scheme {
            value.to_owned()
        } else {
            format!("http://{value}")
        };
        let uri = url::Url::parse(&address).map_err(|_| error)?;
        if !matches!(uri.path(), "" | "/") || uri.query().is_some() || uri.fragment().is_some() {
            return Err("Proxy URLs must not contain a path, query, or fragment.");
        }
        let decode = |text: &str| {
            percent_decode_str(text)
                .decode_utf8()
                .map(|s| s.into_owned())
                .map_err(|_| "Invalid UTF-8 in proxy credentials.")
        };
        let mut proxy = Proxy {
            kind: uri.scheme().to_owned(),
            host: uri.host_str().ok_or(error)?.to_owned(),
            port: uri
                .port_or_known_default()
                .or_else(|| matches!(uri.scheme(), "socks5" | "socks5h").then_some(1080))
                .ok_or("Proxy URL is missing its port.")?,
            username: decode(uri.username())?,
            password: decode(uri.password().unwrap_or_default())?,
            ..Proxy::default()
        };
        if proxy.kind == "socks5h" {
            proxy.kind = "socks5".into();
        }
        proxy.validate()?;
        return Ok(proxy);
    }
    let (host, tail) = plain.ok_or(error)?;
    let mut tail = tail.splitn(3, ':');
    let port = tail.next().unwrap_or_default();
    let user = tail.next();
    let password = tail.next();
    if user.is_some() != password.is_some() {
        return Err(error);
    }
    row(
        "http",
        host,
        port,
        user.unwrap_or_default(),
        password.unwrap_or_default(),
    )
}

fn row(
    kind: &str,
    host: &str,
    port: &str,
    username: &str,
    password: &str,
) -> Result<Proxy, &'static str> {
    let mut proxy = Proxy {
        kind: if kind.is_empty() { "http" } else { kind }.into(),
        host: host.into(),
        port: port
            .trim()
            .parse()
            .map_err(|_| "Port must be a number from 1 to 65535.")?,
        username: username.into(),
        password: password.into(),
        ..Proxy::default()
    };
    proxy.validate()?;
    Ok(proxy)
}

fn csv_rows(input: &str) -> Vec<Row> {
    let has_headers = has_csv_header(input);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(has_headers)
        .flexible(true)
        .from_reader(input.as_bytes());
    let headers: Vec<_> = if has_headers {
        match reader.headers() {
            Ok(headers) => headers
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .collect(),
            Err(_) => return vec![(1, Err("Could not read the CSV header."))],
        }
    } else {
        Vec::new()
    };
    reader
        .records()
        .enumerate()
        .map(|(index, record)| {
            let line = index + if has_headers { 2 } else { 1 };
            let Ok(record) = record else {
                return (line, Err("Could not read CSV row."));
            };
            let line = record
                .position()
                .map(|pos| pos.line() as usize)
                .unwrap_or(line);
            let parsed =
                if has_headers {
                    let get = |names: &[&str]| {
                        headers
                            .iter()
                            .position(|key| names.contains(&key.as_str()))
                            .and_then(|index| record.get(index))
                            .unwrap_or_default()
                    };
                    let address = get(&["proxy", "url"]).trim();
                    let kind = get(&["kind", "protocol", "type"]).trim();
                    let mut proxy = if address.is_empty() {
                        row(
                            kind,
                            get(&["host", "address", "ip"]),
                            get(&["port"]),
                            get(&["username", "user"]),
                            get(&["password", "pass"]),
                        )
                    } else {
                        parse(address)
                    };
                    if let Ok(p) = &mut proxy {
                        p.name = get(&["name"]).into();
                        p.group = get(&["group"]).into();
                        p.expires = get(&["expires", "expiry", "expiration"]).into();
                    }
                    proxy.and_then(|mut p| {
                        p.validate()?;
                        Ok(p)
                    })
                } else {
                    let field = |column| record.get(column).unwrap_or_default();
                    match record.len() {
                1 => parse(field(0).trim()),
                2 | 4 => row("http", field(0), field(1), field(2), field(3)),
                3 | 5 => row(field(0), field(1), field(2), field(3), field(4)),
                _ => Err("Unrecognized CSV columns; add a host,port header or a proxy URL column."),
            }
                };
            (line, parsed)
        })
        .collect()
}

pub(super) fn export(path: &Path, proxies: &[Proxy]) -> Result<(), String> {
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let mut writer = csv::Writer::from_path(path)?;
        writer.write_record(FIELDS)?;
        for proxy in proxies {
            writer.write_record([
                spreadsheet_text(&proxy.name).as_str(),
                spreadsheet_text(&proxy.group).as_str(),
                &proxy.kind,
                &proxy.host,
                &proxy.port.to_string(),
                "",
                "",
                &proxy.expires,
            ])?;
        }
        writer.flush()?;
        Ok(())
    };
    write().map_err(|err| format!("Could not export proxies: {err}"))
}

fn spreadsheet_text(value: &str) -> String {
    if value.trim_start().starts_with(['=', '+', '-', '@']) {
        format!("'{value}")
    } else {
        value.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_formats_and_percent_decodes_credentials() {
        let uri = parse("HTTPS://alice:p%40ss%3Aword@EXAMPLE.com:443").unwrap();
        assert_eq!(uri.kind, "https");
        assert_eq!(uri.host, "example.com");
        assert_eq!(uri.password, "p@ss:word");
        let ipv6 = parse("[2001:db8::1]:8080:alice:p:@word").unwrap();
        assert_eq!(ipv6.endpoint(), "[2001:db8::1]:8080");
        assert_eq!(ipv6.password, "p:@word");
        assert!(parse("socks5://example.com:0").is_err());
        assert!(parse("socks5://example.com:1080/other").is_err());
        assert!(parse("ftp://example.com:1234").is_err());
    }

    #[test]
    fn imports_quoted_csv_metadata_and_skips_secrets_in_export() {
        let raws = csv_rows("name,group,protocol,host,port,username,password,expiration\n\"Office, East\",Ops,SOCKS5,HOST,1080,alice,secret,2030-01-01\n");
        let proxy = raws.into_iter().next().unwrap().1.unwrap();
        assert_eq!(proxy.name, "Office, East");
        assert_eq!(proxy.group, "Ops");
        assert_eq!(proxy.kind, "socks5");
        assert_eq!(proxy.expires, "2030-01-01");
        assert!(!format!("{proxy:?}").contains("secret"));
        let path = std::env::temp_dir().join(format!(
            "proxy-test-{}.csv",
            super::super::storage::new_id().unwrap()
        ));
        export(&path, &[proxy]).unwrap();
        let exported = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(!exported.contains("alice"));
        assert!(!exported.contains("secret"));
        assert_eq!(
            csv_rows(&exported)[0].1.as_ref().unwrap().name,
            "Office, East"
        );
    }
}
