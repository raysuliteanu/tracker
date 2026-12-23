//! Operations: the immutable, versioned records every change is made of, and
//! their CBOR bodies. Unknown kinds and versions decode, so older builds skip
//! what they do not understand.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};

use crate::payload::ObservedRemove;
use crate::{
    ActorId, Dependency, DeviceId, Error, Hlc, MemberInvite, MemberRemove, MemberSet, OpId,
    ProjectCreate, ProjectId, ProjectSet, TaskCreate, TaskLabel, TaskSet,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OpKind {
    ProjectCreate,
    ProjectSet,
    TaskCreate,
    TaskSet,
    TaskLabel,
    DepAdd,
    DepRemove,
    MemberSet,
    MemberInvite,
    MemberRemove,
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
            Self::MemberSet => "member.set",
            Self::MemberInvite => "member.invite",
            Self::MemberRemove => "member.remove",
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
            "member.set" => Self::MemberSet,
            "member.invite" => Self::MemberInvite,
            "member.remove" => Self::MemberRemove,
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

/// Whether this version folds ops of this kind and version; it keeps and
/// skips the others until an upgrade (architecture §5.2).
pub fn is_supported(kind: &OpKind, kind_ver: u16) -> bool {
    match (kind, kind_ver) {
        (OpKind::Unknown(_), _) => false,
        (OpKind::MemberSet | OpKind::MemberInvite | OpKind::MemberRemove, version) => version == 1,
        (_, 1) => true,
        (kind, 2) => *kind != OpKind::DepAdd,
        (OpKind::TaskSet, 3) => true,
        _ => false,
    }
}

impl Op {
    pub fn is_supported(&self) -> bool {
        is_supported(&self.kind, self.kind_ver)
    }

    /// Whether the body decodes for a supported kind and version. The fold skips
    /// supported ops whose body does not.
    pub fn has_valid_body(&self) -> bool {
        match (&self.kind, self.kind_ver) {
            (OpKind::ProjectCreate, 1 | 2) => self.body_is::<ProjectCreate>(),
            (OpKind::ProjectSet, 1 | 2) => self.body_is::<ProjectSet>(),
            (OpKind::TaskCreate, 1 | 2) => self.body_is::<TaskCreate>(),
            (OpKind::TaskSet, 1..=3) => self.body_is::<TaskSet>(),
            (OpKind::TaskLabel, 1) => self.body_is::<TaskLabel>(),
            (OpKind::TaskLabel, 2) => self.body_is::<ObservedRemove<TaskLabel>>(),
            (OpKind::DepAdd | OpKind::DepRemove, 1) => self.body_is::<Dependency>(),
            (OpKind::DepRemove, 2) => self.body_is::<ObservedRemove<Dependency>>(),
            (OpKind::MemberSet, 1) => self.body_is::<MemberSet>(),
            (OpKind::MemberInvite, 1) => self.body_is::<MemberInvite>(),
            (OpKind::MemberRemove, 1) => self.body_is::<MemberRemove>(),
            _ => false,
        }
    }

    fn body_is<T: DeserializeOwned>(&self) -> bool {
        ciborium::de::from_reader::<T, _>(self.body.as_slice()).is_ok()
    }

    pub fn to_cbor(&self) -> Result<Vec<u8>, Error> {
        let mut encoded = Vec::new();
        ciborium::ser::into_writer(self, &mut encoded)?;
        Ok(encoded)
    }

    pub fn from_cbor(encoded: &[u8]) -> Result<Self, Error> {
        Ok(ciborium::de::from_reader(encoded)?)
    }

    /// Decodes an op from another device: exactly one CBOR value, signed by the
    /// device in its clock. Every device must refuse the same records, so this
    /// is stricter than reading the local log.
    pub fn from_received_cbor(encoded: &[u8]) -> Result<Self, Error> {
        let mut rest = encoded;
        let op: Self = ciborium::de::from_reader(&mut rest)?;
        if !rest.is_empty() {
            return Err(Error::InvalidReceivedOp("trailing bytes after the op"));
        }
        if op.device != op.hlc.device() {
            return Err(Error::InvalidReceivedOp(
                "the op's device differs from its clock's",
            ));
        }
        Ok(op)
    }
}
