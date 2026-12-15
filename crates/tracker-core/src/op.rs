use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ActorId, DeviceId, Error, Hlc, OpId, ProjectId};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OpKind {
    ProjectCreate,
    ProjectSet,
    TaskCreate,
    TaskSet,
    TaskLabel,
    DepAdd,
    DepRemove,
    Unknown(String),
}

impl OpKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::ProjectCreate => "project.create",
            Self::ProjectSet => "project.set",
            Self::TaskCreate => "task.create",
            Self::TaskSet => "task.set",
            Self::TaskLabel => "task.label",
            Self::DepAdd => "dep.add",
            Self::DepRemove => "dep.remove",
            Self::Unknown(kind) => kind,
        }
    }
}

impl From<String> for OpKind {
    fn from(kind: String) -> Self {
        match kind.as_str() {
            "project.create" => Self::ProjectCreate,
            "project.set" => Self::ProjectSet,
            "task.create" => Self::TaskCreate,
            "task.set" => Self::TaskSet,
            "task.label" => Self::TaskLabel,
            "dep.add" => Self::DepAdd,
            "dep.remove" => Self::DepRemove,
            _ => Self::Unknown(kind),
        }
    }
}

impl Serialize for OpKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for OpKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Into::into)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Op {
    pub id: OpId,
    pub device: DeviceId,
    pub actor: ActorId,
    pub hlc: Hlc,
    pub project: ProjectId,
    pub kind: OpKind,
    pub kind_ver: u16,
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
}

pub fn encode_body<T>(body: &T) -> Result<Vec<u8>, Error>
where
    T: Serialize + ?Sized,
{
    let mut encoded = Vec::new();
    ciborium::ser::into_writer(body, &mut encoded)?;
    Ok(encoded)
}

impl Op {
    pub fn is_supported(&self) -> bool {
        match (&self.kind, self.kind_ver) {
            (OpKind::Unknown(_), _) => false,
            (_, 1) | (OpKind::TaskLabel | OpKind::DepRemove, 2) => true,
            _ => false,
        }
    }

    pub fn to_cbor(&self) -> Result<Vec<u8>, Error> {
        let mut encoded = Vec::new();
        ciborium::ser::into_writer(self, &mut encoded)?;
        Ok(encoded)
    }

    pub fn from_cbor(encoded: &[u8]) -> Result<Self, Error> {
        Ok(ciborium::de::from_reader(encoded)?)
    }
}
