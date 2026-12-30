//! The virtual network card, behind an interface small enough to fake in a test.

use std::{future::Future, io};

/// One virtual card. The operating system routes packets for the virtual
/// network into it, and treats what we write as packets that just arrived.
pub trait Card: Send + Sync + 'static {
    /// Waits for the next packet that a program sent. An error means that the
    /// card is gone. Only one task may call this. Do not drop the future and
    /// carry on: on Windows that can lose a packet.
    fn recv(&self, buffer: &mut [u8]) -> impl Future<Output = io::Result<usize>> + Send;

    /// Hands one packet to the operating system. Never waits:
    /// [`io::ErrorKind::WouldBlock`] means that there is no room.
    fn try_send(&self, packet: &[u8]) -> io::Result<()>;
}

/// Name of the card. One agent per computer (or network namespace), so one name.
pub const NAME: &str = "meshnet0";

#[cfg(any(target_os = "linux", windows))]
mod real {
    use std::{
        fmt::Display,
        io,
        net::Ipv4Addr,
        time::{Duration, Instant},
    };

    use meshnet_engine::{Device, TUN_MTU};
    use tokio::time::sleep;
    use tun_rs::{AsyncDevice, DeviceBuilder};

    use super::{Card, NAME};

    /// Disappears from the system when dropped.
    pub struct SystemCard {
        device: AsyncDevice,
        address: Ipv4Addr,
        prefix_length: u8,
    }

    impl SystemCard {
        fn has_address(&self) -> io::Result<bool> {
            Ok(self.device.addresses()?.contains(&self.address.into()))
        }

        /// Gives the card its address back if another program has removed it. Returns whether
        /// that was so.
        pub fn restore_address(&self) -> io::Result<bool> {
            if self.has_address()? {
                return Ok(false);
            }
            self.device
                .add_address_v4(self.address, self.prefix_length)?;
            // On Linux our library does not wait to hear whether the kernel agreed.
            match self.has_address()? {
                true => Ok(true),
                false => Err(io::Error::other("the system refused it")),
            }
        }
    }

    impl Card for SystemCard {
        async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
            self.device.recv(buffer).await
        }

        fn try_send(&self, packet: &[u8]) -> io::Result<()> {
            self.device.try_send(packet).map(drop)
        }
    }

    /// How long the last agent may take to put things back.
    const PATIENCE: Duration = Duration::from_secs(5);

    /// Creates the card with this device's address. The network prefix gives the
    /// system one route, to the virtual network. There is never a default route.
    ///
    /// The system gives a card to one process at a time, and takes it back when that
    /// process ends, however it ends. An agent keeps it until everything it has changed on
    /// this computer is put back. So whoever has the card is the only one at work.
    pub async fn create(device: &Device, say: impl Fn(String)) -> Result<SystemCard, String> {
        let started = Instant::now();
        let mut waiting = false;
        let (address, prefix_length) = (device.address, device.network.net().prefix_len());
        loop {
            let builder = DeviceBuilder::new().name(NAME).mtu(TUN_MTU);
            let builder = builder.ipv4(address, prefix_length, None);
            match prepare(builder)?.build_async() {
                Ok(device) => {
                    return Ok(SystemCard {
                        device,
                        address,
                        prefix_length,
                    });
                }
                Err(error)
                    if error.kind() == io::ErrorKind::ResourceBusy
                        && started.elapsed() < PATIENCE => {}
                Err(error) => return Err(explain(&error)),
            }
            if !waiting {
                waiting = true;
                say(format!(
                    "another agent still has the card {NAME}. Waiting for it to finish"
                ));
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    fn explain(error: &io::Error) -> String {
        let hint: &dyn Display = match error.kind() {
            io::ErrorKind::PermissionDenied if cfg!(windows) => {
                &". Creating a network card needs administrator rights: start the terminal with \"Run as administrator\""
            }
            io::ErrorKind::PermissionDenied => &". Creating a network card needs root: use sudo",
            io::ErrorKind::ResourceBusy => &". Another agent is running, stop that one first",
            io::ErrorKind::NotFound if cfg!(target_os = "linux") => {
                &". Is the tun module loaded? /dev/net/tun must exist"
            }
            _ => &"",
        };
        format!("cannot create the virtual card {NAME}: {error}{hint}")
    }

    #[cfg(target_os = "linux")]
    fn prepare(builder: DeviceBuilder) -> Result<DeviceBuilder, String> {
        Ok(builder)
    }

    /// The driver comes from a DLL that runs inside our process with all our
    /// rights. So it is taken from one exact place, never from a search that
    /// could find somebody else's file first.
    #[cfg(windows)]
    fn prepare(builder: DeviceBuilder) -> Result<DeviceBuilder, String> {
        let program = std::env::current_exe()
            .map_err(|error| format!("cannot find out where this program is: {error}"))?;
        let dll = wintun_beside(&program)?;
        Ok(builder.wintun_file(dll))
    }

    #[cfg(windows)]
    fn wintun_beside(program: &std::path::Path) -> Result<String, String> {
        let dll = program.with_file_name("wintun.dll");
        if !dll.is_absolute() || !dll.is_file() {
            return Err(format!(
                "the network card driver is missing: {} does not exist. Get wintun.dll from https://www.wintun.net and put it there",
                dll.display()
            ));
        }
        dll.into_os_string()
            .into_string()
            .map_err(|_| "the folder of this program has a name that is not valid Unicode".into())
    }

    #[cfg(all(test, windows))]
    mod tests {
        #[test]
        fn a_missing_driver_is_explained() {
            let program = std::env::temp_dir()
                .join("ag5-no-such-folder")
                .join("a.exe");
            let error = super::wintun_beside(&program).unwrap_err();
            assert!(error.contains("ag5-no-such-folder\\wintun.dll does not exist"));
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod real {
    use std::{convert::Infallible, io};

    use super::Card;

    pub struct SystemCard(Infallible);

    impl SystemCard {
        pub fn restore_address(&self) -> io::Result<bool> {
            match self.0 {}
        }
    }

    impl Card for SystemCard {
        async fn recv(&self, _: &mut [u8]) -> io::Result<usize> {
            match self.0 {}
        }

        fn try_send(&self, _: &[u8]) -> io::Result<()> {
            match self.0 {}
        }
    }

    pub async fn create(
        _: &meshnet_engine::Device,
        _: impl Fn(String),
    ) -> Result<SystemCard, String> {
        Err("`run` is not supported on this operating system yet, only on Linux and Windows".into())
    }
}

pub use real::{SystemCard, create};
