//! The BSON types and their constructors.

use bson::spec::BinarySubtype;
use bson::{doc, Binary};

use super::test_support::{engine, scalar};
use super::*;

const HEX: &str = "65f0a1b2c3d4e5f6a7b8c9d0";

#[tokio::test(flavor = "multi_thread")]
async fn bson_types_round_trip() {
    let e = engine("fake://engine-bson", Policy::ReadsOnly);
    let oid = bson::oid::ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap();
    let re = bson::Regex {
        pattern: "ab".try_into().unwrap(),
        options: "i".try_into().unwrap(),
    };
    for (js, want) in [
        (
            "NumberLong('9007199254740993')",
            Bson::Int64(9007199254740993),
        ),
        ("NumberInt(5)", Bson::Int32(5)),
        (
            "NumberDecimal('10.50')",
            Bson::Decimal128("10.50".parse().unwrap()),
        ),
        ("ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')", Bson::ObjectId(oid)),
        (
            "ISODate('2026-12-12T10:00:00Z')",
            Bson::DateTime(bson::DateTime::from_millis(1_797_069_600_000)),
        ),
        (
            "Timestamp(1, 2)",
            Bson::Timestamp(bson::Timestamp {
                time: 1,
                increment: 2,
            }),
        ),
        ("MinKey()", Bson::MinKey),
        ("/ab/gi", Bson::RegularExpression(re)),
        ("10n", Bson::Int64(10)),
    ] {
        assert_eq!(scalar(&e, js, 1).await, want, "{js}");
    }
    match e
        .eval("({b: 1, a: {d: NumberLong(2), c: [1, 'x']}})", 9)
        .await
        .result
    {
        Ok(Final::Docs(d)) => {
            assert_eq!(d, vec![doc! {"b": 1, "a": {"d": 2i64, "c": [1, "x"]}}])
        }
        _ => panic!(),
    }
    assert!(e
        .eval("({__bson: 'oid', value: 'zz'})", 10)
        .await
        .result
        .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn printing_typed_values() {
    let e = engine("fake://engine-print-types", Policy::ReadsOnly);
    let out = e
        .eval(
            "print({b: NumberLong(2)}); printjson({c: ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')})",
            1,
        )
        .await;
    assert_eq!(
        out.log,
        vec![
            "{\"b\":2}".to_string(),
            "{\n  \"c\": {\n    \"$oid\": \"65f0a1b2c3d4e5f6a7b8c9d0\"\n  }\n}".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_other_constructors() {
    let e = engine("fake://engine-ctors", Policy::ReadsOnly);
    let uuid = "0123456789abcdef0123456789abcdef";
    assert_eq!(
        scalar(&e, &format!("UUID('{uuid}')"), 1).await,
        Bson::Binary(Binary {
            subtype: BinarySubtype::Uuid,
            bytes: (0..16)
                .map(|i| u8::from_str_radix(&uuid[i * 2..i * 2 + 2], 16).unwrap())
                .collect(),
        })
    );
    assert_eq!(
        scalar(&e, "BinData(0, 'AQI=')", 2).await,
        Bson::Binary(Binary {
            subtype: BinarySubtype::Generic,
            bytes: vec![1, 2],
        })
    );
    assert_eq!(scalar(&e, "MaxKey()", 3).await, Bson::MaxKey);
    assert_eq!(
        scalar(&e, &format!("new ObjectId('{HEX}').toHexString()"), 4).await,
        Bson::String(HEX.into())
    );
    assert_eq!(
        scalar(&e, "ISODate('2026-12-12')", 5).await,
        Bson::DateTime(bson::DateTime::from_millis(1_797_033_600_000))
    );
    // Fresh values: a random id, a random UUID, now.
    for js in [
        "ObjectId().toHexString().length === 24",
        "UUID() instanceof BinData && UUID().subtype === 4",
        "ISODate() instanceof Date && Math.abs(ISODate() - Date.now()) < 60000",
        "NumberLong() + NumberInt() === 0",
    ] {
        assert_eq!(scalar(&e, js, 6).await, Bson::Boolean(true), "{js}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_values_behave_in_javascript() {
    let e = engine("fake://engine-typed-js", Policy::ReadsOnly);
    for (js, want) in [
        (
            format!("ObjectId('{HEX}') instanceof ObjectId"),
            Bson::Boolean(true),
        ),
        (
            format!("String(ObjectId('{HEX}'))"),
            Bson::String(format!("{{\"$oid\":\"{HEX}\"}}")),
        ),
        (
            "JSON.stringify({a: NumberLong(5), t: Timestamp(1, 2)})".into(),
            Bson::String(r#"{"a":5,"t":{"$timestamp":{"t":1,"i":2}}}"#.into()),
        ),
        ("NumberLong(5) + 1".into(), Bson::Int32(6)),
        // The payload is read-only and not enumerable.
        (
            format!(
                "const o = ObjectId('{HEX}'); o.value = 'x'; \
                 o.value === '{HEX}' && Object.keys(o).length === 0"
            ),
            Bson::Boolean(true),
        ),
        (format!("ObjectId('{HEX}').value"), Bson::String(HEX.into())),
    ] {
        assert_eq!(scalar(&e, &js, 1).await, want, "{js}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_constructor_works_with_new() {
    let e = engine("fake://engine-new", Policy::ReadsOnly);
    let oid = bson::oid::ObjectId::parse_str(HEX).unwrap();
    match e
        .eval(
            &format!(
                "({{i: new NumberInt(5), l: new NumberLong(6), d: new NumberDecimal('1.5'), \
                 o: new ObjectId('{HEX}'), b: new BinData(0, 'AQI='), \
                 u: new UUID('0123456789abcdef0123456789abcdef'), t: new Timestamp(1, 2), \
                 lo: new MinKey(), hi: new MaxKey(), \
                 at: new ISODate('2026-12-12T10:00:00Z')}})"
            ),
            1,
        )
        .await
        .result
    {
        Ok(Final::Docs(d)) => {
            let d = &d[0];
            assert_eq!(d.get("i"), Some(&Bson::Int32(5)));
            assert_eq!(d.get("l"), Some(&Bson::Int64(6)));
            assert_eq!(d.get("d"), Some(&Bson::Decimal128("1.5".parse().unwrap())));
            assert_eq!(d.get("o"), Some(&Bson::ObjectId(oid)));
            assert!(matches!(d.get("b"), Some(Bson::Binary(b)) if b.bytes == [1, 2]));
            assert!(
                matches!(d.get("u"), Some(Bson::Binary(b)) if b.subtype == BinarySubtype::Uuid)
            );
            assert_eq!(
                d.get("t"),
                Some(&Bson::Timestamp(bson::Timestamp {
                    time: 1,
                    increment: 2
                }))
            );
            assert_eq!(d.get("lo"), Some(&Bson::MinKey));
            assert_eq!(d.get("hi"), Some(&Bson::MaxKey));
            assert_eq!(
                d.get("at"),
                Some(&Bson::DateTime(bson::DateTime::from_millis(
                    1_797_069_600_000
                )))
            );
        }
        other => panic!("{:?}", other.err()),
    }
    // The boxed int behaves as a number and keeps the range check.
    for js in [
        "new NumberInt(5) + 1 === 6 && new NumberInt(5) instanceof NumberInt",
        "String(new NumberInt(-7)) === '-7'",
        "try { new NumberInt(2 ** 40) } catch (e) { e instanceof RangeError }",
    ] {
        assert_eq!(scalar(&e, js, 2).await, Bson::Boolean(true), "{js}");
    }
    assert!(e
        .eval("({__bson: 'int', value: 2 ** 40})", 3)
        .await
        .result
        .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn brands_are_own_properties_and_forgeries_are_checked() {
    let e = engine("fake://engine-forged", Policy::ReadsOnly);
    let oid = bson::oid::ObjectId::parse_str(HEX).unwrap();
    // Any own `__bson`, enumerable or not, is a brand.
    assert_eq!(
        scalar(&e, &format!("({{__bson: 'oid', value: '{HEX}'}})"), 1).await,
        Bson::ObjectId(oid)
    );
    assert_eq!(
        scalar(
            &e,
            &format!("Object.defineProperty({{value: '{HEX}'}}, '__bson', {{value: 'oid'}})"),
            2
        )
        .await,
        Bson::ObjectId(oid)
    );
    // An inherited one is not.
    match e
        .eval(&format!("Object.create(ObjectId('{HEX}'))"), 3)
        .await
        .result
    {
        Ok(Final::Docs(d)) => assert_eq!(d, vec![doc! {}]),
        other => panic!("{:?}", other.err()),
    }
    for js in [
        "({__bson: 'oid', value: 'zz'})",
        "({__bson: 'nope'})",
        "({__bson: 1})",
        "({__bson: 'long', value: 5})",
        "({__bson: 'timestamp', t: -1, i: 0})",
        "({__bson: 'binary', subtype: 0, base64: '%%'})",
        "({__bson: 'regex', pattern: 'a\\u0000', options: ''})",
        "({__bson: 'other', value: '{\"a\": 1}'})",
        "new Date(NaN)",
        "2n ** 64n",
    ] {
        match e.eval(js, 4).await.result {
            Err(DbError::Query { .. }) => {}
            other => panic!("{js}: {:?}", other.err()),
        }
    }
    // Inside host functions and constructors the errors are catchable TypeErrors, and
    // RangeErrors for numbers that do not fit.
    for js in [
        "try { print({__bson: 'oid', value: 'zz'}) } catch (e) { e instanceof TypeError }",
        "try { ObjectId('zz') } catch (e) { e instanceof TypeError }",
        "try { NumberDecimal('ten') } catch (e) { e instanceof TypeError }",
        "try { BinData(0, '%%') } catch (e) { e instanceof TypeError }",
        "try { ISODate('yesterday') } catch (e) { e instanceof TypeError }",
        "try { print(2n ** 64n) } catch (e) { e instanceof RangeError }",
        "try { NumberInt(2 ** 40) } catch (e) { e instanceof RangeError }",
        "try { NumberLong('99999999999999999999') } catch (e) { e instanceof RangeError }",
        "try { Timestamp(2 ** 32, 0) } catch (e) { e instanceof RangeError }",
        "try { BinData(256, '') } catch (e) { e instanceof RangeError }",
    ] {
        assert_eq!(scalar(&e, js, 5).await, Bson::Boolean(true), "{js}");
    }
}
