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
    use std::{fmt::Display, io};

    use meshnet_engine::{Device, TUN_MTU};
    use tun_rs::{AsyncDevice, DeviceBuilder};

    use super::{Card, NAME};

    /// Disappears from the system when dropped.
    pub struct SystemCard(AsyncDevice);

    impl Card for SystemCard {
        async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.recv(buffer).await
        }

        fn try_send(&self, packet: &[u8]) -> io::Result<()> {
            self.0.try_send(packet).map(drop)
        }
    }

    /// Creates the card with this device's address. The network prefix gives the
    /// system one route, to the virtual network. There is never a default route.
    /// Must be called inside a Tokio runtime.
    pub fn create(device: &Device) -> Result<SystemCard, String> {
        let builder = DeviceBuilder::new().name(NAME).mtu(TUN_MTU).ipv4(
            device.address,
            device.network.net().prefix_len(),
            None,
        );
        let builder = prepare(builder)?;
        builder
            .build_async()
            .map(SystemCard)
            .map_err(|error| explain(&error))
    }

    fn explain(error: &io::Error) -> String {
        let hint: &dyn Display = match error.kind() {
            io::ErrorKind::PermissionDenied if cfg!(windows) => {
                &". Creating a network card needs administrator rights: start the terminal with \"Run as administrator\""
            }
            io::ErrorKind::PermissionDenied => &". Creating a network card needs root: use sudo",
            io::ErrorKind::ResourceBusy => &". Is another agent running?",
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

    impl Card for SystemCard {
        async fn recv(&self, _: &mut [u8]) -> io::Result<usize> {
            match self.0 {}
        }

        fn try_send(&self, _: &[u8]) -> io::Result<()> {
            match self.0 {}
        }
    }

    pub fn create(_: &meshnet_engine::Device) -> Result<SystemCard, String> {
        Err("`run` is not supported on this operating system yet, only on Linux and Windows".into())
    }
}

pub use real::{SystemCard, create};
