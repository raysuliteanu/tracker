use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId};

fn sample_op(kind: OpKind) -> Op {
    Op {
        id: OpId::from_bytes([0x10; 16]),
        device: DeviceId::from_bytes([0x20; 16]),
        actor: ActorId::from_bytes([0x30; 16]),
        hlc: Hlc::new(100, 2, DeviceId::from_bytes([0x20; 16])),
        project: ProjectId::from_bytes([0x40; 16]),
        kind,
        kind_ver: 1,
        body: vec![0xde, 0xad, 0xbe, 0xef],
    }
}

#[test]
fn known_kinds_match_golden_cbor() {
    let cases = [
        (
            OpKind::ProjectCreate,
            include_bytes!("fixtures/project.create.cbor").as_slice(),
        ),
        (
            OpKind::ProjectSet,
            include_bytes!("fixtures/project.set.cbor").as_slice(),
        ),
        (
            OpKind::TaskCreate,
            include_bytes!("fixtures/task.create.cbor").as_slice(),
        ),
        (
            OpKind::TaskSet,
            include_bytes!("fixtures/task.set.cbor").as_slice(),
        ),
        (
            OpKind::TaskLabel,
            include_bytes!("fixtures/task.label.cbor").as_slice(),
        ),
    ];

    for (kind, fixture) in cases {
        let op = sample_op(kind);
        let encoded = op.to_cbor().expect("operation should encode");
        assert_eq!(encoded, fixture);

        let decoded = Op::from_cbor(fixture).expect("golden fixture should decode");
        assert_eq!(decoded, op);
    }
}

#[test]
fn unknown_kind_and_version_decode_and_reencode_losslessly() {
    let op = Op {
        kind: OpKind::Unknown("future.kind".to_owned()),
        kind_ver: 42,
        ..sample_op(OpKind::TaskSet)
    };
    let encoded = op.to_cbor().expect("operation should encode");

    let decoded = Op::from_cbor(&encoded).expect("unknown kind and version should decode");

    assert_eq!(decoded, op);
    assert_eq!(
        decoded
            .to_cbor()
            .expect("unknown operation should re-encode"),
        encoded
    );
}
