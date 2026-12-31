//! A log file that never fills the disk: when it is full, it becomes the older one, and the one
//! before that goes.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Weeks of a quiet network. With the older one, there are at most two of these.
pub(crate) const LIMIT: u64 = 1024 * 1024;

/// Each write is one message, and gets the time in front.
pub(crate) struct LogFile {
    path: PathBuf,
    limit: u64,
    /// `None` after it could not be opened. The next message tries again.
    file: Option<File>,
    size: u64,
}

impl LogFile {
    /// Goes on with the file that is there. Fails if nobody can write there, so that a wrong
    /// path is noticed at the start.
    pub(crate) fn open(path: &Path, limit: u64) -> io::Result<Self> {
        let (file, size) = append_to(path)?;
        Ok(Self {
            path: path.to_owned(),
            limit,
            file: Some(file),
            size,
        })
    }

    /// `agent.log` becomes `agent.old.log`.
    fn older(&self) -> PathBuf {
        self.path.with_extension("old.log")
    }
}

/// Only for us, as far as the file can say so: it has names of devices and their addresses.
fn append_to(path: &Path) -> io::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

impl Write for LogFile {
    fn write(&mut self, message: &[u8]) -> io::Result<usize> {
        let time = utc(SystemTime::now());
        let line = [time.as_bytes(), b" ", message].concat();
        if self.size + line.len() as u64 > self.limit && self.size > 0 {
            // Windows moves no file that is open. If somebody else has it open too, its end is
            // lost: a full disk would be worse.
            self.file = None;
            if fs::rename(&self.path, self.older()).is_err() {
                File::create(&self.path)?;
            }
        }
        let file = match &mut self.file {
            Some(file) => file,
            None => {
                let (file, size) = append_to(&self.path)?;
                self.size = size;
                self.file.insert(file)
            }
        };
        file.write_all(&line)?;
        self.size += line.len() as u64;
        Ok(message.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Such as `2026-12-31 23:59:59Z`.
fn utc(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (mut days, rest) = (seconds / 86_400, seconds % 86_400);
    let leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let february = 28 + u64::from(leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!(
        "{year}-{month:02}-{:02} {hour:02}:{minute:02}:{second:02}Z",
        days + 1
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn times_are_written_as_people_write_them() {
        for (seconds, expected) in [
            (0, "1970-01-01 00:00:00Z"),
            (951_782_399, "2000-02-28 23:59:59Z"),
            (951_782_400, "2000-02-29 00:00:00Z"),
            (951_868_800, "2000-03-01 00:00:00Z"),
            (1_798_761_599, "2026-12-31 23:59:59Z"),
            (1_798_761_600, "2027-01-01 00:00:00Z"),
        ] {
            assert_eq!(utc(UNIX_EPOCH + Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn it_has_a_limit_and_keeps_one_older_file() {
        let folder = std::env::temp_dir().join(format!("st15-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let path = folder.join("agent.log");
        let old = folder.join("agent.old.log");
        let mut log = LogFile::open(&path, 200).unwrap();
        for number in 0..100 {
            log.write_all(format!("message {number}\n").as_bytes())
                .unwrap();
            assert!(fs::metadata(&path).unwrap().len() <= 200);
        }
        let read = |path| fs::read_to_string(path).unwrap();
        assert!(read(&path).ends_with("Z message 99\n"), "{}", read(&path));
        assert!(fs::metadata(&old).unwrap().len() <= 200);
        // Nothing between the two is lost.
        let both = read(&old) + &read(&path);
        let numbers: Vec<u32> = both
            .lines()
            .map(|line| line.rsplit_once(' ').unwrap().1.parse().unwrap())
            .collect();
        assert!(numbers.windows(2).all(|pair| pair[1] == pair[0] + 1));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);

        // A second run goes on where the first one stopped.
        drop(log);
        let size = fs::metadata(&path).unwrap().len();
        let mut log = LogFile::open(&path, 10_000).unwrap();
        log.write_all(b"again\n").unwrap();
        assert!(fs::metadata(&path).unwrap().len() > size);
        // Longer than the limit is still better than nothing.
        let mut tiny = LogFile::open(&folder.join("tiny.log"), 5).unwrap();
        tiny.write_all(b"a long message\n").unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert!(LogFile::open(&path, 200).is_err());
    }
}
