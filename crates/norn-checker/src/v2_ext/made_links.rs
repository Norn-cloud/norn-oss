pub struct MadeLink<'bound, 'stated, T> {
    pub source: &'bound T,
    pub link: &'stated str,
    pub target: &'bound T,
}

pub fn made_links<'bound, 'stated, T>(
    bound: &'bound [T],
    created_type: impl Fn(&T) -> (bool, &str),
    links_of: impl Fn(&str) -> Vec<(&'stated str, &'stated str)>,
) -> Vec<MadeLink<'bound, 'stated, T>> {
    let mut made = Vec::new();
    for source in bound {
        let (created, owner) = created_type(source);
        if !created {
            continue;
        }
        for (link, target) in links_of(owner) {
            let mut targets = bound
                .iter()
                .filter(|&other| created_type(other) == (false, target));
            if let (Some(target), None) = (targets.next(), targets.next()) {
                made.push(MadeLink {
                    source,
                    link,
                    target,
                });
            }
        }
    }
    made
}
