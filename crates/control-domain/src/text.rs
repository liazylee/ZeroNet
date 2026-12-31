//! Values that JSON carries as text, written and read by their own `Display` and `FromStr`.
//! For `#[serde(with = "...")]`.

use std::{fmt::Display, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

pub fn serialize<S: Serializer>(value: &impl Display, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(value)
}

pub fn deserialize<'de, T, D>(from: D) -> Result<T, D::Error>
where
    T: FromStr<Err: Display>,
    D: Deserializer<'de>,
{
    String::deserialize(from)?.parse().map_err(D::Error::custom)
}

/// What a rule is about: the number of a device, or an object for machines behind one.
///
/// They differ in kind, on purpose. If the machines were one more field beside the number, a
/// careless reader could overlook it, and take a rule for one camera for a rule about the
/// gateway itself.
pub mod destination {
    use std::fmt;

    use serde::{
        Deserialize, Deserializer, Serialize, Serializer,
        de::{Error, MapAccess, Visitor, value::MapAccessDeserializer},
    };

    use crate::{Destination, DeviceId, Prefix};

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Machines {
        #[serde(with = "super::device_id")]
        gateway: DeviceId,
        #[serde(serialize_with = "super::serialize", deserialize_with = "machines")]
        prefix: Prefix,
    }

    /// A person may write one machine without `/32`. We always write it.
    fn machines<'de, D: Deserializer<'de>>(from: D) -> Result<Prefix, D::Error> {
        Prefix::of_machines(&String::deserialize(from)?).map_err(D::Error::custom)
    }

    pub fn serialize<S: Serializer>(destination: &Destination, to: S) -> Result<S::Ok, S::Error> {
        match *destination {
            Destination::Device(id) => super::device_id::serialize(&id, to),
            Destination::Subnet { gateway, prefix } => Machines { gateway, prefix }.serialize(to),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Destination, D::Error> {
        struct Either;

        impl<'de> Visitor<'de> for Either {
            type Value = Destination;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    r#"the number of a device, or machines behind one: {"gateway": 2, "prefix": "192.168.10.50/32"}"#,
                )
            }

            fn visit_u64<E: Error>(self, id: u64) -> Result<Destination, E> {
                Ok(Destination::Device(DeviceId(id)))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Destination, A::Error> {
                let Machines { gateway, prefix } =
                    Machines::deserialize(MapAccessDeserializer::new(map))?;
                Ok(Destination::Subnet { gateway, prefix })
            }
        }

        from.deserialize_any(Either)
    }
}

/// A list of values, each in its text form.
pub mod list {
    use super::{Deserialize, Deserializer, Display, Error, FromStr, Serializer};

    pub fn serialize<S: Serializer>(values: &[impl Display], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(values.iter().map(ToString::to_string))
    }

    pub fn deserialize<'de, T, D>(from: D) -> Result<Vec<T>, D::Error>
    where
        T: FromStr<Err: Display>,
        D: Deserializer<'de>,
    {
        let texts = Vec::<String>::deserialize(from)?;
        let values = texts.iter().map(|text| text.parse());
        values.collect::<Result<_, _>>().map_err(D::Error::custom)
    }
}

/// A value that may be missing.
pub mod option {
    use super::{Deserialize, Deserializer, Display, Error, FromStr, Serialize, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<impl Display>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_ref().map(ToString::to_string).serialize(to)
    }

    pub fn deserialize<'de, T, D>(from: D) -> Result<Option<T>, D::Error>
    where
        T: FromStr<Err: Display>,
        D: Deserializer<'de>,
    {
        let text = Option::<String>::deserialize(from)?;
        text.map(|text| text.parse().map_err(D::Error::custom))
            .transpose()
    }
}

/// A device id is a plain number.
pub mod device_id {
    use super::{Deserialize, Deserializer, Serializer};
    use crate::DeviceId;

    pub fn serialize<S: Serializer>(id: &DeviceId, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_u64(id.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<DeviceId, D::Error> {
        u64::deserialize(from).map(DeviceId)
    }
}
