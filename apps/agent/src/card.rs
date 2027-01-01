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
#[cfg(not(target_os = "macos"))]
pub const NAME: &str = "meshnet0";

/// macOS takes a unit number. Request one particular unit so that a second agent
/// cannot silently get a different card and compete for the same routes.
#[cfg(target_os = "macos")]
pub const NAME: &str = "utun90";

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod real {
    use std::{
        fmt::Display,
        io,
        net::{IpAddr, Ipv4Addr},
        time::{Duration, Instant},
    };

    use meshnet_engine::{Device, Prefix, TUN_MTU};
    use tokio::time::sleep;
    use tun_rs::{AsyncDevice, DeviceBuilder};

    use super::{Card, NAME};

    /// Disappears from the system when dropped.
    pub struct SystemCard {
        device: AsyncDevice,
        address: Ipv4Addr,
        network: Prefix,
    }

    impl SystemCard {
        /// Undoes what another program has done to the card's address. Returns whether there
        /// was such a thing.
        ///
        /// Programs usually send from the first address in the virtual network, and the engine
        /// refuses every sender but ours. So it is not enough that ours is there: whatever comes
        /// before it goes, also the rare one that the route would not have used.
        pub fn restore_address(&self) -> io::Result<bool> {
            let ours = IpAddr::from(self.address);
            let found = self.addresses()?;
            if found.first() == Some(&ours) {
                return Ok(false);
            }
            for other in found.into_iter().take_while(|address| *address != ours) {
                self.device.remove_address(other)?;
            }
            // It may have gone together with the other one.
            if !self.addresses()?.contains(&ours) {
                let length = self.network.net().prefix_len();
                self.device.add_address_v4(self.address, length)?;
            }
            // On Linux our library does not wait to hear whether the kernel agreed.
            match self.addresses()?.first() == Some(&ours) {
                true => Ok(true),
                false => Err(io::Error::other("the system refused it")),
            }
        }

        /// Those in the virtual network, in the order of the system.
        fn addresses(&self) -> io::Result<Vec<IpAddr>> {
            let mut all = self.device.addresses()?;
            all.retain(|address| match address {
                IpAddr::V4(address) => self.network.net().contains(address),
                IpAddr::V6(_) => false,
            });
            Ok(all)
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
        let (address, network) = (device.address, device.network);
        #[cfg(target_os = "macos")]
        {
            if !device.publishes.is_empty() {
                return Err(
                    "a gateway needs Linux so far. Remove `publishes` from [device]".into(),
                );
            }
            crate::local_networks::utun::preflight(network).map_err(|e| explain(&e))?;
        }
        loop {
            let builder = DeviceBuilder::new().name(NAME).mtu(TUN_MTU);
            let builder = builder.ipv4(address, network.net().prefix_len(), None);
            match prepare(builder)?.build_async() {
                Ok(device) => {
                    let card = SystemCard {
                        device,
                        address,
                        network,
                    };
                    #[cfg(target_os = "macos")]
                    card.check_utun().map_err(|e| explain(&e))?;
                    return Ok(card);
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
            io::ErrorKind::AddrInUse if cfg!(target_os = "macos") => {
                &". This utun is already in use. Stop the other agent or VPN first"
            }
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

    #[cfg(target_os = "macos")]
    fn prepare(builder: DeviceBuilder) -> Result<DeviceBuilder, String> {
        // tun-rs otherwise logs a route error and still returns a working file
        // descriptor. Manage just the virtual prefix and check it ourselves.
        Ok(builder.associate_route(false).packet_information(false))
    }

    #[cfg(target_os = "macos")]
    impl SystemCard {
        fn check_utun(&self) -> io::Result<()> {
            if self.device.name()? != NAME {
                return Err(io::Error::other("macOS assigned a different utun"));
            }
            if self.addresses()?.first() != Some(&IpAddr::V4(self.address)) {
                return Err(io::Error::other("macOS did not set the virtual address"));
            }
            crate::local_networks::utun::ensure_route(self.network, self.address)
        }
    }

    /// By this number, Windows knows the network again when the card is made anew. With a random
    /// one, each start would add another network to the list that Windows keeps for ever, and
    /// what somebody has chosen for it, such as "private", would be lost. There is only one card
    /// at a time, so one number is enough. It means nothing, and must never change.
    #[cfg(windows)]
    const IDENTITY: u128 = 0x6d65_7368_6e65_4774_8a5e_30c1_92f7_b64d;

    /// The driver comes from a DLL that runs inside our process with all our
    /// rights. So it is taken from one exact place, never from a search that
    /// could find somebody else's file first.
    #[cfg(windows)]
    fn prepare(builder: DeviceBuilder) -> Result<DeviceBuilder, String> {
        let program = std::env::current_exe()
            .map_err(|error| format!("cannot find out where this program is: {error}"))?;
        let dll = wintun_beside(&program)?;
        Ok(builder.wintun_file(dll).device_guid(IDENTITY))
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

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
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
        Err("`run` is supported only on Linux, macOS and Windows".into())
    }
}

pub use real::{SystemCard, create};
