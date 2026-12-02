use super::{
    BTreeMap, BTreeSet, CONFLICTING_LAWS, DerivedFinding, Exhausted, Grade, LINEAR_INTEGER, LawRow,
    Meaning, Node, Normal, Table, Value, ValueCheck, Values, budget, check_expression, json,
    native_range, refuted, revalidates, search, valuation,
};

pub(super) fn law_checks(
    values: &mut Values,
    subject: &str,
    laws: &[LawRow<'_>],
    fields: &Table<'_>,
) -> Result<(), Exhausted> {
    let mut decided = Vec::new();
    for row in laws {
        let member = row.law.id.clone();
        let excepted = !row.law.exceptions.is_empty();
        if let Some(text) = &row.law.condition {
            let member = format!("{member} condition");
            let meaning = Meaning {
                excepted,
                kind: "law",
                subject: row.artifact,
                member: &member,
                never: "the law's condition never holds, so the law never applies",
                always: "the law's condition always holds",
            };
            let normal = values.normalize(text.as_str(), "self", fields)?;
            check_expression(values, &meaning, normal, fields)?;
        }
        let meaning = Meaning {
            excepted,
            kind: "law",
            subject: row.artifact,
            member: &member,
            never: "no object can satisfy the law: every object it applies to violates it",
            always: "the law holds for every value: it constrains nothing",
        };
        let (applies, demands) = values.law(&row.law, fields)?;
        check_expression(values, &meaning, demands, fields)?;
        if excepted {
            continue;
        }
        if let (Ok(applies), Ok(demands)) = (applies, values.law(&row.law, fields)?.1) {
            decided.push((row, applies, demands));
        }
    }
    for (index, left) in decided.iter().enumerate() {
        for right in decided.iter().skip(index.saturating_add(1)) {
            values.charge(fields.len().saturating_add(1))?;
            if let Some(check) = law_pair(subject, left, right, fields, &mut values.work.left)? {
                values.push(check)?;
            }
        }
    }
    Ok(())
}

type Decided<'a> = (&'a LawRow<'a>, Normal, Normal);

fn overlap_witness(
    applies: [&Normal; 2],
    fields: &Table<'_>,
    used: &BTreeSet<usize>,
    work: &mut u64,
) -> Result<Option<Value>, String> {
    let both = Node::Logic(
        true,
        applies.iter().map(|normal| normal.node.clone()).collect(),
    );
    let Some(env) = search(&both, fields, used, work)?.0 else {
        return Ok(None);
    };
    let mut row = BTreeMap::new();
    for normal in applies {
        let values = valuation(&env, normal, fields);
        if !revalidates(&values, normal, fields, true, work)? {
            return Ok(None);
        }
        row.extend(values);
    }
    Ok(Some(json!(row)))
}

fn law_pair(
    subject: &str,
    (left, left_applies, left_demands): &Decided<'_>,
    (right, right_applies, right_demands): &Decided<'_>,
    fields: &Table<'_>,
    work: &mut u64,
) -> Result<Option<ValueCheck>, Exhausted> {
    let parts = [left_applies, left_demands, right_applies, right_demands];
    let scales: BTreeSet<u32> = parts
        .iter()
        .filter(|normal| !normal.reads.is_empty())
        .map(|normal| normal.scale)
        .collect();
    if scales.len() > 1 {
        return Ok(None);
    }
    let used: BTreeSet<usize> = parts
        .iter()
        .flat_map(|normal| normal.reads.iter())
        .filter_map(|name| fields.get(name).map(|field| field.slot))
        .collect();
    let all = Node::Logic(
        true,
        parts.iter().map(|normal| normal.node.clone()).collect(),
    );
    let member = format!("{} & {}", left.law.id, right.law.id);
    let mut check = ValueCheck::unknown("law_pair", subject, &member, String::new());
    let conflict = match refuted(&all, false, fields, &used, work) {
        Ok(conflict) => conflict,
        Err(reason) => {
            check.reason = budget(reason)?;
            return Ok(Some(check));
        }
    };
    if !conflict {
        return Ok(None);
    }
    if !native_range(&all, fields) {
        check.reason = "the laws conflict over the integers, but an intermediate can leave the native decimal range".into();
        return Ok(Some(check));
    }
    match overlap_witness([left_applies, right_applies], fields, &used, work) {
        Ok(Some(row)) => {
            check.grade = Grade::Proved;
            check.fragment = Some(LINEAR_INTEGER);
            check.reason = "decided: the laws conflict".into();
            check.findings.push(DerivedFinding {
                code: CONFLICTING_LAWS,
                message: format!(
                    "{subject}: laws {} and {} both apply to a stored object, and no object can satisfy both",
                    left.artifact, right.artifact
                ),
                witness: json!({"laws": [left.artifact, right.artifact], "bothApply": row}),
            });
        }
        Ok(None) => {
            check.reason = "no stored object where both laws apply was found and replayed".into();
        }
        Err(reason) => {
            check.reason = budget(reason)?;
        }
    }
    Ok(Some(check))
}
