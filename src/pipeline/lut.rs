//! 3D colour lookup tables in the `.cube` format (Adobe's, used by most
//! colour grading tools), for colour filters.
//!
//! The user's LUTs are the `.cube` files in `$XDG_CONFIG_HOME/iris/luts/`.
//! Each is identified by a hash of its file name, so a saved choice still
//! finds its file when others are added or removed.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

/// The largest table we accept. 65 is the biggest size grading tools
/// commonly export.
const MAX_SIZE: usize = 128;

/// A 3D lookup table: `size` points along each axis.
#[derive(Clone, Debug, PartialEq)]
pub struct Lut {
    pub size: usize,
    /// `size³` RGB entries, red changing fastest, then green, then blue.
    pub entries: Vec<[f32; 3]>,
}

impl Lut {
    /// Parses a `.cube` file's text. 1D tables, and domains other than
    /// 0 to 1, aren't supported.
    pub fn parse_cube(text: &str) -> Result<Lut> {
        let mut size = None;
        let mut entries = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut words = line.split_whitespace();
            // unwrap(): the line isn't empty, so it has a first word.
            let first = words.next().unwrap();
            match first {
                "TITLE" => {}
                "LUT_3D_SIZE" => {
                    let value: usize = words
                        .next()
                        .and_then(|word| word.parse().ok())
                        .with_context(|| format!("line {number}: LUT_3D_SIZE needs a number"))?;
                    ensure!(
                        (2..=MAX_SIZE).contains(&value),
                        "line {number}: a size of {value} is outside 2 to {MAX_SIZE}"
                    );
                    size = Some(value);
                }
                "LUT_1D_SIZE" => bail!("line {number}: 1D LUTs aren't supported, only 3D ones"),
                "DOMAIN_MIN" | "DOMAIN_MAX" => {
                    let expected = if first == "DOMAIN_MIN" { 0.0 } else { 1.0 };
                    let values = parse_floats(words, 3, number)?;
                    ensure!(
                        values.iter().all(|&value| value == expected),
                        "line {number}: only a domain of 0 to 1 is supported"
                    );
                }
                _ if first.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') => {
                    let rest = parse_floats(words, 2, number)?;
                    let red: f32 = first
                        .parse()
                        .with_context(|| format!("line {number}: {first:?} isn't a number"))?;
                    entries.push([red, rest[0], rest[1]]);
                }
                // Other keywords, such as LUT_IN_VIDEO_RANGE, don't change
                // how the table is read.
                _ => {}
            }
        }
        let size = size.context("the file has no LUT_3D_SIZE line")?;
        ensure!(
            entries.len() == size * size * size,
            "a size of {size} needs {} entries, but the file has {}",
            size * size * size,
            entries.len()
        );
        Ok(Lut { size, entries })
    }

    /// Returns a table that changes nothing, for tests and as the
    /// pipeline's placeholder when no LUT is chosen.
    pub fn identity(size: usize) -> Lut {
        let step = 1.0 / (size - 1) as f32;
        let mut entries = Vec::with_capacity(size * size * size);
        for blue in 0..size {
            for green in 0..size {
                for red in 0..size {
                    entries.push([red as f32 * step, green as f32 * step, blue as f32 * step]);
                }
            }
        }
        Lut { size, entries }
    }
}

/// Parses the rest of line `number`, which should be `count` numbers.
fn parse_floats<'a>(
    words: impl Iterator<Item = &'a str>,
    count: usize,
    number: usize,
) -> Result<Vec<f32>> {
    let values = words
        .map(|word| {
            word.parse()
                .with_context(|| format!("line {number}: {word:?} isn't a number"))
        })
        .collect::<Result<Vec<f32>>>()?;
    ensure!(
        values.len() == count,
        "line {number}: expected {count} numbers after the first word, found {}",
        values.len()
    );
    Ok(values)
}

/// One of the user's LUT files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LutFile {
    /// The hash of the file name that identifies it, never 0, which means
    /// no LUT.
    pub id: u32,
    /// The file name without `.cube`, to show users.
    pub name: String,
    pub path: PathBuf,
}

/// Returns the directory LUTs are read from.
pub fn directory() -> Result<PathBuf> {
    Ok(crate::profiles::config_directory()?.join("luts"))
}

/// Lists the `.cube` files in `directory`, sorted by name. A directory
/// that doesn't exist has none.
pub fn list(directory: &Path) -> Vec<LutFile> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<LutFile> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let is_cube = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("cube"));
            if !is_cube {
                return None;
            }
            let file_name = path.file_name()?.to_str()?;
            let name = path.file_stem()?.to_str()?.to_string();
            Some(LutFile {
                id: file_id(file_name),
                name,
                path,
            })
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// Hashes a file name with 32-bit FNV-1a, avoiding 0.
fn file_id(file_name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in file_name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_small_cube_file() {
        let text = "\
# made by hand
TITLE \"swap red and blue\"
LUT_3D_SIZE 2
DOMAIN_MIN 0 0 0
DOMAIN_MAX 1.0 1.0 1.0
0 0 0
0 0 1
0 1 0
0 1 1
1 0 0
1 0 1
1 1 0
1.0 1.0 1.0
";
        let lut = Lut::parse_cube(text).unwrap();
        assert_eq!(lut.size, 2);
        // The second entry is pure red in, so blue out.
        assert_eq!(lut.entries[1], [0.0, 0.0, 1.0]);
        assert_eq!(lut.entries[7], [1.0, 1.0, 1.0]);
    }

    #[test]
    fn identity_round_trips_through_the_parser() {
        let lut = Lut::identity(3);
        let mut text = String::from("LUT_3D_SIZE 3\n");
        for [red, green, blue] in &lut.entries {
            text.push_str(&format!("{red} {green} {blue}\n"));
        }
        assert_eq!(Lut::parse_cube(&text).unwrap(), lut);
    }

    #[test]
    fn refuses_a_short_table() {
        let error = Lut::parse_cube("LUT_3D_SIZE 2\n0 0 0\n").unwrap_err();
        assert!(error.to_string().contains("needs 8 entries"), "{error}");
    }

    #[test]
    fn refuses_an_entry_with_two_numbers() {
        assert!(Lut::parse_cube("LUT_3D_SIZE 2\n0 0\n").is_err());
    }

    #[test]
    fn refuses_1d_tables() {
        assert!(Lut::parse_cube("LUT_1D_SIZE 16\n").is_err());
    }

    #[test]
    fn refuses_other_domains() {
        let text = "LUT_3D_SIZE 2\nDOMAIN_MAX 2 2 2\n";
        assert!(Lut::parse_cube(text).is_err());
    }

    #[test]
    fn lists_cube_files_by_name() {
        let directory = std::env::temp_dir().join(format!("iris-lut-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        for name in ["warm.cube", "Cool.CUBE", "notes.txt"] {
            fs::write(directory.join(name), "").unwrap();
        }
        let files = list(&directory);
        fs::remove_dir_all(&directory).unwrap();
        let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["Cool", "warm"]);
        assert_ne!(files[0].id, files[1].id);
    }

    #[test]
    fn a_missing_directory_has_no_luts() {
        assert!(list(Path::new("/nonexistent/iris/luts")).is_empty());
    }
}
