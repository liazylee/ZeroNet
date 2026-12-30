//! Lines for people, from programs that must never wait for whoever reads them.
//!
//! Ctrl-S in a terminal, or a program at the other end of a pipe that has stopped reading,
//! makes every write wait. In a loop that carries packets, one such line stops everybody's
//! traffic. So a thread of its own writes, and only that thread waits.

use std::{
    collections::VecDeque,
    io::Write,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

/// Lines waiting to be written. A program that works says far fewer at once.
const ROOM: usize = 1000;
/// For the last lines of a program. Whoever has stopped reading must not keep it running.
const PATIENCE: Duration = Duration::from_secs(1);

/// The way to one output. Every clone leads to the same one, and lines keep their order.
#[derive(Clone)]
pub struct Lines(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    news: Condvar,
    all_written: Condvar,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<Entry>,
    /// The thread has taken something and is not finished with it.
    writing: bool,
}

enum Entry {
    Line(String),
    /// So many lines had no room at this place.
    Missing(u64),
}

impl Lines {
    /// Make one for each output, when the program starts: its thread stays until the program
    /// ends. Panics if the system cannot start a thread.
    pub fn new(output: impl Write + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            news: Condvar::new(),
            all_written: Condvar::new(),
        });
        let lines = Self(Arc::clone(&shared));
        thread::spawn(move || shared.write_to(output));
        lines
    }

    /// Never waits for the output and never fails. If too many lines are waiting already,
    /// this one is only counted, and the number is written in its place.
    pub fn say(&self, line: impl Into<String>) {
        let line = line.into();
        let mut state = self.0.lock();
        let has_room = state.waiting.len() < ROOM;
        match state.waiting.back_mut() {
            _ if has_room => state.waiting.push_back(Entry::Line(line)),
            Some(Entry::Missing(number)) => *number += 1,
            _ => state.waiting.push_back(Entry::Missing(1)),
        }
        drop(state);
        self.0.news.notify_one();
    }

    /// Waits until everything has been written, but at most a second. Call it when the
    /// program ends, or the last lines may be lost.
    pub fn flush(&self) {
        let state = self.0.lock();
        let busy = |state: &mut State| state.writing || !state.waiting.is_empty();
        let _ = self.0.all_written.wait_timeout_while(state, PATIENCE, busy);
    }
}

impl Shared {
    fn write_to(&self, mut output: impl Write) {
        let mut state = self.lock();
        loop {
            let Some(entry) = state.waiting.pop_front() else {
                state.writing = false;
                self.all_written.notify_all();
                let next = self.news.wait(state);
                state = next.unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            state.writing = true;
            drop(state);
            let mut text = match entry {
                Entry::Line(line) => line,
                Entry::Missing(1) => "(1 line is missing here: nobody was reading)".into(),
                Entry::Missing(number) => {
                    format!("({number} lines are missing here: nobody was reading)")
                }
            };
            text.push('\n');
            // Nobody may be reading any more. That is no reason to stop.
            let _ = output.write_all(text.as_bytes());
            let _ = output.flush();
            state = self.lock();
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Every change is a single step, so the state is always intact.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::{io, sync::mpsc, time::Instant};

    use super::*;

    /// Keeps what is written. While `gate` is locked by the test, every write waits.
    #[derive(Clone, Default)]
    struct Output {
        gate: Arc<Mutex<()>>,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let _open = self.gate.lock().unwrap();
            self.written.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Output {
        fn lines(&self) -> Vec<String> {
            let text = String::from_utf8(self.written.lock().unwrap().clone()).unwrap();
            text.lines().map(str::to_owned).collect()
        }
    }

    /// However busy this computer is.
    fn flush_all(lines: &Lines) {
        let is_busy = || {
            let state = lines.0.lock();
            state.writing || !state.waiting.is_empty()
        };
        while is_busy() {
            lines.flush();
        }
    }

    #[test]
    fn lines_arrive_complete_and_in_order_whoever_says_them() {
        let output = Output::default();
        let lines = Lines::new(output.clone());
        lines.say("first\n    and its second half");
        thread::scope(|scope| {
            for name in ["a", "b"] {
                let lines = lines.clone();
                scope.spawn(move || (100..300).for_each(|n| lines.say(format!("{name} {n}"))));
            }
        });
        flush_all(&lines);
        let written = output.lines();
        assert_eq!(written[..2], ["first", "    and its second half"]);
        assert_eq!(written.len(), 2 + 400);
        for name in ["a", "b"] {
            let of_one: Vec<_> = written.iter().filter(|l| l.starts_with(name)).collect();
            assert!(of_one.len() == 200 && of_one.is_sorted(), "{of_one:?}");
        }
    }

    /// If saying something waited for the reader, this would never end.
    #[test]
    fn a_reader_that_stops_costs_lines_but_no_time_and_they_are_counted() {
        let output = Output::default();
        let lines = Lines::new(output.clone());
        let closed = output.gate.lock().unwrap();
        let said = 3 * ROOM;
        (0..said).for_each(|number| lines.say(number.to_string()));
        assert_eq!(output.lines(), [""; 0]);
        drop(closed);
        flush_all(&lines);
        lines.say("afterwards");
        flush_all(&lines);

        let written = output.lines();
        // The thread may have had one more in its hands.
        let kept = written.len() - 2;
        assert!(kept == ROOM || kept == ROOM + 1, "{kept}");
        for (number, line) in written[..kept].iter().enumerate() {
            assert_eq!(*line, number.to_string());
        }
        let missing = said - kept;
        assert_eq!(
            written[kept..],
            [
                format!("({missing} lines are missing here: nobody was reading)"),
                "afterwards".into()
            ]
        );
    }

    #[test]
    fn a_reader_that_never_comes_back_cannot_keep_the_program() {
        let output = Output::default();
        let _closed = output.gate.lock().unwrap();
        let lines = Lines::new(output.clone());
        lines.say("last words");
        let start = Instant::now();
        lines.flush();
        let waited = start.elapsed();
        assert!(waited >= PATIENCE && waited < 20 * PATIENCE, "{waited:?}");
    }

    /// Like a pipe whose reader is gone, and like a disk that is full for a while.
    #[test]
    fn an_output_that_fails_is_tried_again_with_the_next_line() {
        struct Failing(mpsc::Sender<String>);
        impl Write for Failing {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let text = String::from_utf8_lossy(bytes).into_owned();
                let fails = text.starts_with("lost");
                let _ = self.0.send(text);
                match fails {
                    true => Err(io::ErrorKind::BrokenPipe.into()),
                    false => Ok(bytes.len()),
                }
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        let (tried, attempts) = mpsc::channel();
        let lines = Lines::new(Failing(tried));
        for line in ["lost 1", "lost 2", "kept"] {
            lines.say(line);
        }
        flush_all(&lines);
        let attempts: Vec<_> = attempts.try_iter().collect();
        assert_eq!(attempts, ["lost 1\n", "lost 2\n", "kept\n"]);
    }
}
