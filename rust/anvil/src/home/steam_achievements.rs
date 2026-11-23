//! Read Steam's local achievement cache for the selected account.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GameProgress {
    pub unlocked: Option<usize>,
    pub total: Option<usize>,
}

type Fields<'a> = Vec<(&'a str, Value<'a>)>;

enum Value<'a> {
    Object(Fields<'a>),
    Number(u64),
    Other,
}

fn field<'tree, 'data>(fields: &'tree Fields<'data>, key: &str) -> Option<&'tree Value<'data>> {
    fields
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
}

fn object<'tree, 'data>(fields: &'tree Fields<'data>, key: &str) -> Option<&'tree Fields<'data>> {
    match field(fields, key)? {
        Value::Object(children) => Some(children),
        _ => None,
    }
}

fn number(fields: &Fields<'_>, key: &str) -> Option<u64> {
    match field(fields, key)? {
        Value::Number(number) => Some(*number),
        _ => None,
    }
}

fn take<'a>(input: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (value, remaining) = input.split_at_checked(length)?;
    *input = remaining;
    Some(value)
}

fn nul_string<'a>(input: &mut &'a [u8]) -> Option<&'a str> {
    let end = input.iter().position(|&byte| byte == 0)?;
    let (string, remaining) = input.split_at(end);
    *input = remaining.get(1..)?;
    Some(std::str::from_utf8(string).unwrap_or_default())
}

// Binary KeyValues records carry a one-byte type followed by a NUL-terminated
// key. Unknown or truncated records are rejected without affecting other games.
fn fields<'a>(input: &mut &'a [u8], depth: usize) -> Option<Fields<'a>> {
    if depth == 0 {
        return None;
    }
    let mut output = Vec::new();
    loop {
        let (&kind, remaining) = input.split_first()?;
        *input = remaining;
        if matches!(kind, 8 | 11) {
            return Some(output);
        }
        let key = nul_string(input)?;
        let value = match kind {
            0 => Value::Object(fields(input, depth - 1)?),
            1 => {
                nul_string(input)?;
                Value::Other
            }
            2 => Value::Number(u64::from(u32::from_le_bytes(
                take(input, 4)?.try_into().ok()?,
            ))),
            7 | 10 => Value::Number(u64::from_le_bytes(take(input, 8)?.try_into().ok()?)),
            3 | 4 | 6 => {
                take(input, 4)?;
                Value::Other
            }
            _ => return None,
        };
        output.push((key, value));
    }
}

fn read_cache(path: &Path) -> Option<Vec<u8>> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    ((bytes.len() as u64) <= LIMIT).then_some(bytes)
}

fn bit_mask(entries: &Fields<'_>, include: impl Fn(&Value<'_>) -> bool) -> u32 {
    entries.iter().fold(0, |mask, (key, value)| {
        if !include(value) {
            return mask;
        }
        key.parse::<u32>()
            .ok()
            .and_then(|bit| 1u32.checked_shl(bit))
            .map_or(mask, |bit| mask | bit)
    })
}

fn timed_unlocks(stat: &Fields<'_>) -> Option<u32> {
    object(stat, "AchievementTimes").map(|times| {
        bit_mask(
            times,
            |value| matches!(value, Value::Number(timestamp) if *timestamp > 0),
        )
    })
}

fn game_progress(dir: &Path, account: u32, app: u32) -> Option<GameProgress> {
    let schema = read_cache(&dir.join(format!("UserGameStatsSchema_{app}.bin")));
    let schema = schema
        .as_deref()
        .and_then(|mut bytes| fields(&mut bytes, 32));
    let app_key = app.to_string();
    let stats = schema
        .as_ref()
        .and_then(|schema| object(schema, &app_key))
        .and_then(|app| object(app, "stats"));
    let cached = read_cache(&dir.join(format!("UserGameStats_{account}_{app}.bin")));
    let cached = cached
        .as_deref()
        .and_then(|mut bytes| fields(&mut bytes, 32));
    let cache = cached.as_ref().and_then(|cached| object(cached, "cache"));

    if let Some(stats) = stats {
        let mut total = 0;
        let mut unlocked = 0;
        for (id, value) in stats {
            let Value::Object(stat) = value else { continue };
            let Some(bits) = object(stat, "bits") else {
                continue;
            };
            let declared = bit_mask(bits, |value| matches!(value, Value::Object(_)));
            total += declared.count_ones() as usize;
            if let Some(stat) = cache.and_then(|cache| object(cache, id)) {
                let flags = number(stat, "data")
                    .map(|flags| flags as u32)
                    .or_else(|| timed_unlocks(stat))
                    .unwrap_or_default();
                unlocked += (declared & flags).count_ones() as usize;
            }
        }
        return Some(GameProgress {
            unlocked: (total == 0 || cache.is_some()).then_some(unlocked),
            total: Some(total),
        });
    }

    // Without a schema, Steam can still identify achievement bits through
    // its unlock timestamps. Ordinary numeric stats are never counted.
    let mut unlocked = None;
    for (_, value) in cache? {
        let Value::Object(stat) = value else { continue };
        if let Some(bits) = timed_unlocks(stat) {
            let current = number(stat, "data").map_or(bits, |flags| bits & flags as u32);
            *unlocked.get_or_insert(0) += current.count_ones() as usize;
        }
    }
    unlocked.map(|unlocked| GameProgress {
        unlocked: Some(unlocked),
        total: None,
    })
}

pub(super) fn read(steam: &Path, account: u32) -> BTreeMap<u32, GameProgress> {
    let dir = steam.join("appcache/stats");
    let prefix = format!("UserGameStats_{account}_");
    let Some(files) = std::fs::read_dir(&dir).ok() else {
        return BTreeMap::new();
    };
    let apps: BTreeSet<u32> = files
        .flatten()
        .filter_map(|entry| {
            let filename = entry.file_name();
            let name = filename.to_str()?.strip_suffix(".bin")?;
            name.strip_prefix("UserGameStatsSchema_")
                .or_else(|| name.strip_prefix(&prefix))?
                .parse()
                .ok()
        })
        .collect();
    apps.into_iter()
        .filter_map(|app| Some((app, game_progress(&dir, account, app)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_game_and_excludes_stale_unlocks_and_other_accounts() {
        let steam = std::env::temp_dir().join(format!(
            "ps5-wc-achievements-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let dir = steam.join("appcache/stats");
        std::fs::create_dir_all(&dir).unwrap();
        let schema = b"\x0042\0\x00stats\0\x001\0\x00bits\0\x000\0\x00display\0\x00name\0\x01english\0First Win\0\x08\x08\x08\x001\0\x08\x002\0\x08\x08\x08\x08\x08\x08";
        // Bits 0 and 1 are unlocked. Bit 1 has no timestamp, and the stale
        // timestamp for bit 2 must not count as an unlock.
        let stats = b"\x00cache\0\x001\0\x02data\0\x03\0\0\0\x00AchievementTimes\0\x020\0\x14\0\0\0\x022\0\x28\0\0\0\x08\x08\x08\x08";
        std::fs::write(dir.join("UserGameStatsSchema_42.bin"), schema).unwrap();
        std::fs::write(dir.join("UserGameStats_1_42.bin"), stats).unwrap();
        std::fs::write(dir.join("UserGameStats_2_99.bin"), stats).unwrap();
        std::fs::write(dir.join("UserGameStats_1_99.bin"), &stats[..12]).unwrap();

        let other_schema = [&b"\x0043"[..], &schema[3..]].concat();
        std::fs::write(dir.join("UserGameStatsSchema_43.bin"), other_schema).unwrap();
        std::fs::write(dir.join("UserGameStats_2_43.bin"), stats).unwrap();
        std::fs::write(dir.join("UserGameStats_1_44.bin"), stats).unwrap();

        assert_eq!(
            read(&steam, 1),
            BTreeMap::from([
                (
                    42,
                    GameProgress {
                        unlocked: Some(2),
                        total: Some(3)
                    }
                ),
                (
                    43,
                    GameProgress {
                        unlocked: None,
                        total: Some(3)
                    }
                ),
                (
                    44,
                    GameProgress {
                        unlocked: Some(1),
                        total: None
                    }
                ),
            ])
        );
        std::fs::remove_dir_all(steam).unwrap();
    }
}
