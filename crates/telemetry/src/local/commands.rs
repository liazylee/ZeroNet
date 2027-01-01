//! The second place: one command from the client, one answer from the service.

use std::{io, sync::Arc, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    task::spawn_blocking,
    time::timeout,
};

use super::{
    BindError, FETCH_PATIENCE, FetchError, Listener, Location, WRITE_PATIENCE, accept_all, knock,
    read_document, system, write,
};
use crate::{Command, Refused, RefusedKind, Reply};

/// With the line feed at its end.
const LONGEST_COMMAND: usize = 4096;
/// For the whole line. Whoever needs longer is not a program that wants something.
const READ_PATIENCE: Duration = Duration::from_secs(2);

/// Where the service takes commands. Everybody may look. Only some may change something, and
/// the system says who asks.
pub struct CommandListener(Listener);

impl CommandListener {
    /// Must be called inside a Tokio runtime.
    pub fn bind(location: &Location) -> Result<Self, BindError> {
        Listener::bind_for_commands(location).map(Self)
    }
}

/// What a client wants.
#[derive(Debug)]
pub struct Asked {
    /// Already refused if this client may not have it, or if nobody can understand it.
    pub command: Result<Command, Refused>,
    /// Whether this client may do more than look.
    pub may_change: bool,
}

/// Answers everyone who connects, for as long as it is polled. `answer` may write to a disk:
/// it does not run on a thread that others wait for.
pub async fn serve_commands(
    listener: CommandListener,
    answer: impl Fn(Asked) -> Reply + Send + Sync + 'static,
) {
    let answer = Arc::new(answer);
    accept_all(listener.0, |client| converse(client, Arc::clone(&answer))).await;
}

async fn converse(
    mut client: system::Client,
    answer: Arc<impl Fn(Asked) -> Reply + Send + Sync + 'static>,
) {
    let may_change = system::may_change(&client);
    let Ok(Ok(Some(line))) = timeout(READ_PATIENCE, read_line(&mut client)).await else {
        return; // It wanted nothing, or too slowly.
    };
    let asked = Asked {
        command: understand(&line, may_change),
        may_change,
    };
    let Ok(reply) = spawn_blocking(move || answer(asked)).await else {
        return; // The service is stopping.
    };
    let reply = serde_json::to_vec(&reply).expect("a reply is always valid JSON");
    if timeout(WRITE_PATIENCE, write(&mut client, &reply))
        .await
        .is_err()
    {
        system::give_up(client);
    }
}

/// Everything before the first line feed. If there is none where it must be, what came: that is
/// no command, and the client hears so. `None` if the client has gone without a word.
async fn read_line(client: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut input = client.take(LONGEST_COMMAND as u64);
    loop {
        let known = line.len();
        let more = input.read_buf(&mut line).await?;
        if let Some(end) = line[known..].iter().position(|&byte| byte == b'\n') {
            line.truncate(known + end);
            return Ok(Some(line));
        }
        if more == 0 {
            // Without its end it may be only half of what somebody wanted.
            return Ok((!line.is_empty()).then(Vec::new));
        }
    }
}

fn understand(line: &[u8], may_change: bool) -> Result<Command, Refused> {
    let refused = |kind, text: &str| Refused {
        kind,
        text: text.into(),
    };
    // The parser's own words could quote the key.
    let command = serde_json::from_slice(line).map_err(|_| {
        refused(
            RefusedKind::NotUnderstood,
            "this service does not know such a command",
        )
    })?;
    if may_change || command == Command::Look {
        Ok(command)
    } else {
        Err(refused(
            RefusedKind::NotAllowed,
            "whoever asks may only look",
        ))
    }
}

/// Asks the service at `location` to do something.
pub async fn command(location: &Location, command: &Command) -> Result<Reply, FetchError> {
    let mut line = serde_json::to_vec(command).expect("a command is always valid JSON");
    line.push(b'\n');
    if line.len() > LONGEST_COMMAND {
        return Err(FetchError::CommandTooLong);
    }
    let answer = timeout(FETCH_PATIENCE, async {
        let mut connection = knock(|| system::connect_for_commands(&location.0)).await?;
        connection.write_all(&line).await.map_err(FetchError::Io)?;
        read_document(connection).await
    });
    let answer = answer.await.unwrap_or(Err(FetchError::TooSlow))?;
    serde_json::from_str(&answer).map_err(FetchError::NotUnderstood)
}
