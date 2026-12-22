//! The commands of the shell methods that change indexes and collections.

use bson::{doc, Bson, Document};

use super::shell::{Call, Method, Shape};
use super::writes::{documents, namespace, options, Answer};
use crate::db::mongo::writes::WriteOp;
use crate::i18n::{trf, Msg};

/// Argument `i` as the options of a DDL command, which the server checks. The ones in `taken`
/// are refused: they would replace an argument the barrier classified, or that the call
/// answers with. So is any `$...`, which would speak to the server past the command (`$db`).
fn ddl_options(call: &Call<'_>, i: usize, taken: &[&str]) -> Result<Document, String> {
    let options = options(call, i)?;
    let reserved = |name: &&String| name.starts_with('$') || taken.contains(&name.as_str());
    match options.keys().find(reserved) {
        None => Ok(options),
        Some(name) => Err(trf(
            Msg::MongoNotAnOption,
            &[("op", &call.op), ("name", name)],
        )),
    }
}

/// `createIndex` and `createIndexes`, which answer the names of the indexes.
pub(super) fn create_indexes(
    method: Method,
    shape: Shape<'_>,
    call: &Call<'_>,
) -> Result<(WriteOp, Answer), String> {
    let one = method == Method::CreateIndex;
    let keys = if one {
        vec![call.required_doc(0)?]
    } else {
        documents(shape, call)?
    };
    if keys.is_empty() {
        return Err(trf(Msg::MongoNoDocuments, &[("op", &call.op)]));
    }
    let options = ddl_options(call, 1, &["key"])?;
    let (mut names, mut indexes) = (Vec::new(), Vec::new());
    for keys in keys {
        let name = index_name(&keys);
        let mut index = doc! {"key": keys, "name": name};
        index.extend(options.clone());
        names.extend(index.get("name").cloned());
        indexes.push(Bson::Document(index));
    }
    let ns = namespace(call);
    let cmd = doc! {"createIndexes": ns.coll, "indexes": indexes};
    let answer = match names.pop() {
        Some(name) if one => Answer::Value(name),
        last => {
            names.extend(last);
            Answer::Reply(Bson::Array(names))
        }
    };
    Ok((WriteOp::Command { db: ns.db, cmd }, answer))
}

/// The name an index gets when the user gives none: `a_1_b_-1`.
fn index_name(keys: &Document) -> String {
    let parts: Vec<String> = keys
        .iter()
        .map(|(field, order)| match order {
            Bson::String(kind) => format!("{field}_{kind}"),
            Bson::Double(n) => format!("{field}_{n}"),
            other => format!("{field}_{other}"),
        })
        .collect();
    parts.join("_")
}

/// The index a `dropIndex` or `dropIndexes` names. Only a `dropIndexes()` with no argument
/// means every index: not one that got `undefined`, nor a `dropIndex("*")`.
pub(super) fn index_to_drop(method: Method, call: &Call<'_>) -> Result<Bson, String> {
    let many = method == Method::DropIndexes;
    if many && call.count() == 0 {
        return Ok("*".into());
    }
    match call.get(0) {
        Some(Bson::String(name)) if many || name != "*" => Ok(name.as_str().into()),
        Some(Bson::Document(keys)) => Ok(keys.clone().into()),
        Some(Bson::Array(names)) if many && names.iter().all(|n| n.as_str().is_some()) => {
            Ok(names.clone().into())
        }
        _ => Err(call.bad_arg(Msg::MongoArgIndex, 0)),
    }
}

/// `renameCollection`, `createCollection`, `createView` and `dropDatabase`.
pub(super) fn change_collections(
    method: Method,
    call: &Call<'_>,
) -> Result<(WriteOp, Answer), String> {
    let ns = namespace(call);
    let mut reply = doc! {"ok": 1};
    let (db, cmd) = match method {
        Method::RenameCollection => {
            let to = call.string(0)?;
            let drop_target = match call.get(1) {
                None => false,
                Some(Bson::Boolean(drop)) => *drop,
                Some(_) => return Err(call.bad_arg(Msg::MongoArgBoolean, 1)),
            };
            let cmd = doc! {
                "renameCollection": format!("{}.{}", ns.db, ns.coll),
                "to": format!("{}.{to}", ns.db),
                "dropTarget": drop_target,
            };
            ("admin".to_string(), cmd)
        }
        Method::CreateView => {
            let mut cmd = doc! {"create": call.string(0)?, "viewOn": call.string(1)?};
            let pipeline = match call.get(2) {
                None => Vec::new(),
                Some(Bson::Array(stages)) if stages.iter().all(|s| s.as_document().is_some()) => {
                    stages.clone()
                }
                Some(_) => return Err(trf(Msg::MongoArgPipeline, &[("op", &call.op)])),
            };
            cmd.insert("pipeline", pipeline);
            cmd.extend(ddl_options(call, 3, &["create", "viewOn", "pipeline"])?);
            (ns.db, cmd)
        }
        Method::DropDatabase => {
            reply.insert("dropped", ns.db.clone());
            (ns.db, doc! {"dropDatabase": 1})
        }
        Method::CreateCollection => {
            let mut cmd = doc! {"create": call.string(0)?};
            cmd.extend(ddl_options(call, 1, &["create"])?);
            (ns.db, cmd)
        }
        _ => return Err(call.not_a_method()),
    };
    Ok((WriteOp::Command { db, cmd }, Answer::Reply(reply.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_names_are_the_ones_of_the_shell() {
        for (keys, want) in [
            (doc! {"a": 1, "b": -1}, "a_1_b_-1"),
            (doc! {"a.b": 1_i64, "$**": 1.0}, "a.b_1_$**_1"),
            (doc! {"t": "text"}, "t_text"),
        ] {
            assert_eq!(index_name(&keys), want);
        }
    }
}
