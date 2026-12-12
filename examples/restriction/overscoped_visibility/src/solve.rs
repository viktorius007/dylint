//! From the facts of one crate to the narrowest visibility each of its declarations allows.
//!
//! A declaration starts at what its uses need. Constraints then widen it until no workspace
//! lint at deny would reject the result; a declaration the solver cannot show safe keeps its
//! written visibility (it is "pinned").

use crate::facts::{CrateFacts, Decl, Edge, EdgeKind, Graph, Kind, ModPath, Scope, UseFact};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The text that replaces a visibility: empty for private.
pub fn written(scope: &Scope, module: &[String]) -> String {
    match render(scope, module).as_str() {
        "private" => String::new(),
        text => text.to_owned(),
    }
}

/// How a scope is written at a declaration in `module`.
pub fn render(scope: &Scope, module: &[String]) -> String {
    match scope {
        None => "pub".to_owned(),
        Some(path) if path.as_slice() == module => "private".to_owned(),
        Some(path) if path.is_empty() => "pub(crate)".to_owned(),
        Some(path) if module.len() == path.len() + 1 && module.starts_with(path) => {
            "pub(super)".to_owned()
        }
        Some(path) => format!("pub(in crate::{})", path.join("::")),
    }
}

fn node_keys(graph: &Graph) -> BTreeMap<&str, usize> {
    graph
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| node.key.as_deref().map(|key| (key, index)))
        .collect()
}

#[expect(clippy::too_many_lines)]
pub fn solve(input: &Input<'_>) -> Outcome {
    let mut base: BTreeMap<String, Scope> = BTreeMap::new();
    for uses in input.uses.values() {
        for UseFact { key, from } in uses {
            let Some(decl) = input.decls.get(key) else {
                continue;
            };
            let need = from.as_ref().map(|from| lca(&decl.module, from));
            let current = base.entry(key.clone()).or_insert_with(|| need.clone());
            *current = widen(current, &need);
        }
    }
    for key in input.external {
        base.insert(key.clone(), None);
    }
    for (key, module) in input.doc_uses {
        if let Some(decl) = input.decls.get(key) {
            let need = Some(lca(&decl.module, module));
            let current = base.entry(key.clone()).or_insert_with(|| need.clone());
            *current = widen(current, &need);
        }
    }
    let module_decl: BTreeMap<ModPath, String> = input
        .decls
        .iter()
        .filter(|(_, decl)| decl.kind == Kind::Mod)
        .map(|(key, decl)| {
            let mut path = decl.module.clone();
            path.push(decl.name.clone());
            (path, key.clone())
        })
        .collect();
    let mut state = State {
        input,
        need: base.clone(),
        base,
        pins: BTreeMap::new(),
        module_decl,
    };
    for (key, decl) in input.decls {
        if let Some(why) = &decl.pinned {
            state.pin(key, why);
        }
    }
    let mut rounds = 0;
    loop {
        rounds += 1;
        state.propagate();
        let finals = state.finals();
        let mut pins: Vec<(String, String)> = Vec::new();
        let mut unexplained = None;
        let is_narrowed = |key: &str| {
            input
                .decls
                .get(key)
                .is_some_and(|decl| finals.get(key) != Some(&decl.declared))
        };
        for (session_id, facts) in input.own {
            let session = Session::new(facts, input.decls, &finals, &state.module_decl);
            let before = session.live(|index| session.seed_before(index));
            let after = session.live(|index| session.seed_after(index));
            let graph = &facts.graph;
            let mut violations: Vec<(usize, &str, bool)> = Vec::new();
            for (index, node) in graph.nodes.iter().enumerate() {
                let decl = node.key.as_deref().and_then(|key| input.decls.get(key));
                let final_pub = node
                    .key
                    .as_deref()
                    .is_some_and(|key| finals.get(key) == Some(&None));
                if before[index] && !after[index] && node.warned && !node.quiet {
                    violations.push((index, "`dead_code` would report it or what it uses", true));
                } else if final_pub && node.level >= 2 && !session.reach[index] {
                    violations.push((index, "`unreachable_pub` would report it", false));
                } else if final_pub
                    && decl.is_some_and(|decl| {
                        decl.kind.names_a_type() && decl.kind != Kind::TraitAlias
                    })
                    && node.level >= 3
                    && session.reach[index]
                    && !session.export[index]
                {
                    violations.push((index, "`unnameable_types` would report it", false));
                }
            }
            for (index, why, dead) in violations {
                let node = &graph.nodes[index];
                let mut found = false;
                if dead {
                    // Walk back from the casualty to the seeds it was live from; any seed that
                    // lost its status names the declarations to keep.
                    let mut reverse: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
                    for (from, to) in &graph.edges {
                        reverse[*to as usize].push(*from as usize);
                    }
                    for (item, node) in graph.nodes.iter().enumerate() {
                        if let Some(pair) = node.unsolved {
                            for part in <[_; 2]>::from(pair).into_iter().flatten() {
                                reverse[part as usize].push(item);
                            }
                        }
                        if let Some(parent) = node.parent
                            && node.field
                            && graph.nodes[parent as usize].repr_fields_live
                        {
                            reverse[item].push(parent as usize);
                        }
                    }
                    let mut seen = vec![false; graph.nodes.len()];
                    let mut queue = VecDeque::from([index]);
                    while let Some(current) = queue.pop_front() {
                        if std::mem::replace(&mut seen[current], true) || !before[current] {
                            continue;
                        }
                        if session.seed_before(current) && !session.seed_after(current) {
                            for key in session.blockers(current, &state.module_decl, &is_narrowed) {
                                pins.push((key, why.to_owned()));
                                found = true;
                            }
                        }
                        queue.extend(reverse[current].iter().copied());
                    }
                } else {
                    // Not a dead-code casualty: what keeps the node itself reachable.
                    for key in session.blockers(index, &state.module_decl, &is_narrowed) {
                        pins.push((key, why.to_owned()));
                        found = true;
                    }
                }
                if !found {
                    unexplained = Some(format!(
                        "{why} (`{}` in session {session_id}), and no single declaration explains it",
                        node.key.as_deref().unwrap_or("?")
                    ));
                }
            }
            // A narrowed `use` must still be used in every session that compiles it.
            let used: BTreeSet<&str> = input
                .uses
                .get(session_id)
                .into_iter()
                .flatten()
                .filter(|fact| fact.from.is_some())
                .map(|fact| fact.key.as_str())
                .collect();
            for decl in &facts.decls {
                if decl.kind == Kind::Use
                    && is_narrowed(&decl.key)
                    && !used.contains(decl.key.as_str())
                {
                    pins.push((
                        decl.key.clone(),
                        "`unused_imports` would report it once it is no longer exported".to_owned(),
                    ));
                }
            }
        }
        let mut changed = false;
        for (key, why) in &pins {
            changed |= state.pin(key, why);
        }
        if !changed {
            if let Some(why) = unexplained {
                // Keep every narrowed declaration of the crate rather than guess.
                let narrowed: Vec<String> = input
                    .decls
                    .keys()
                    .filter(|key| is_narrowed(key))
                    .cloned()
                    .collect();
                for key in narrowed {
                    state.pin(&key, &why);
                }
                state.propagate();
            }
            break;
        }
        if rounds > MAX_ROUNDS {
            break;
        }
    }
    let finals = state.finals();
    let mut kept = BTreeMap::new();
    for (key, decl) in input.decls {
        let base = state
            .base
            .get(key)
            .cloned()
            .unwrap_or_else(|| Some(decl.module.clone()));
        if narrower(&base, &decl.declared) && finals.get(key) == Some(&decl.declared) {
            let why = state.pins.get(key).cloned().unwrap_or_else(|| {
                "a declaration it must stay as visible as keeps its visibility".to_owned()
            });
            kept.insert(key.clone(), why);
        }
    }
    let mut coupled: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut statements: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (key, decl) in input.decls {
        if let Some(stmt) = &decl.stmt {
            statements.entry(stmt).or_default().push(key);
        }
    }
    let edges: Vec<&Edge> = input
        .own
        .values()
        .flat_map(|facts| facts.edges.iter())
        .filter(|edge| edge.why == EdgeKind::Reexport)
        .collect();
    for (key, decl) in input.decls {
        if finals.get(key) == Some(&decl.declared) {
            continue;
        }
        let mut with: BTreeSet<String> = BTreeSet::new();
        if let Some(stmt) = &decl.stmt {
            with.extend(statements[stmt.as_str()].iter().map(|&key| key.to_owned()));
        }
        for edge in &edges {
            if edge.lower == *key || edge.upper == *key {
                with.insert(edge.lower.clone());
                with.insert(edge.upper.clone());
            }
        }
        with.remove(key);
        with.retain(|other| {
            input
                .decls
                .get(other)
                .is_some_and(|decl| finals.get(other) != Some(&decl.declared))
        });
        if !with.is_empty() {
            coupled.insert(key.clone(), with.into_iter().collect());
        }
    }
    Outcome {
        finals,
        kept,
        coupled,
    }
}

/// The wider of two scopes that both contain the same module.
pub fn widen(a: &Scope, b: &Scope) -> Scope {
    match (a, b) {
        (Some(a), Some(b)) => Some(lca(a, b)),
        _ => None,
    }
}

pub struct Input<'a> {
    pub decls: &'a BTreeMap<String, Decl>,
    /// Uses of this crate's declarations, per session that made them.
    pub uses: &'a BTreeMap<String, Vec<UseFact>>,
    /// The crate's own sessions.
    pub own: &'a BTreeMap<String, CrateFacts>,
    /// Extra edges found from documentation.
    pub doc_edges: &'a BTreeSet<Edge>,
    /// Declarations an external use outside the recorded paths needs (doctests, doc links from
    /// other crates).
    pub external: &'a BTreeSet<String>,
    /// Extra local uses (intra-doc links): `(key, module)`.
    pub doc_uses: &'a BTreeSet<(String, ModPath)>,
}

pub struct Outcome {
    pub finals: BTreeMap<String, Scope>,
    /// Why a declaration kept a visibility its uses alone would narrow.
    pub kept: BTreeMap<String, String>,
    /// Declarations that narrow together with each narrowed one.
    pub coupled: BTreeMap<String, Vec<String>>,
}

struct State<'a> {
    input: &'a Input<'a>,
    need: BTreeMap<String, Scope>,
    base: BTreeMap<String, Scope>,
    pins: BTreeMap<String, String>,
    module_decl: BTreeMap<ModPath, String>,
}

impl State<'_> {
    fn declared(&self, key: &str) -> Option<&Scope> {
        self.input.decls.get(key).map(|decl| &decl.declared)
    }

    fn finals(&self) -> BTreeMap<String, Scope> {
        let mut finals = BTreeMap::new();
        for (key, decl) in self.input.decls {
            let need = self
                .need
                .get(key)
                .cloned()
                .unwrap_or_else(|| Some(decl.module.clone()));
            let value = if narrower(&need, &decl.declared) {
                need
            } else {
                decl.declared.clone()
            };
            finals.insert(key.clone(), value);
        }
        finals
    }

    fn raise(&mut self, key: &str, to: &Scope) -> bool {
        let Some(decl) = self.input.decls.get(key) else {
            return false;
        };
        let current = self
            .need
            .get(key)
            .cloned()
            .unwrap_or_else(|| Some(decl.module.clone()));
        // Every scope the constraints produce is widened to one containing the declaration.
        let target = to.as_ref().map(|path| lca(path, &decl.module));
        let wider = widen(&current, &target);
        if wider == current {
            return false;
        }
        self.need.insert(key.to_owned(), wider);
        true
    }

    fn pin(&mut self, key: &str, why: &str) -> bool {
        if self.pins.contains_key(key) || !self.input.decls.contains_key(key) {
            return false;
        }
        self.pins.insert(key.to_owned(), why.to_owned());
        true
    }

    /// Raises needs until every structural constraint holds.
    fn propagate(&mut self) {
        let decls = self.input.decls;
        let mut statements: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut fields: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (key, decl) in decls {
            if let Some(stmt) = &decl.stmt {
                statements.entry(stmt).or_default().push(key);
            }
            if decl.kind == Kind::Field
                && decl.declared.is_none()
                && let Some(parent) = &decl.parent
            {
                fields.entry(parent).or_default().push(key);
            }
        }
        let edges: Vec<&Edge> = self
            .input
            .own
            .values()
            .flat_map(|facts| facts.edges.iter())
            .chain(self.input.doc_edges.iter())
            .filter(|edge| edge.why != EdgeKind::Glob && edge.why != EdgeKind::Reach)
            .collect();
        let pins: Vec<(String, Scope)> = self
            .pins
            .keys()
            .filter_map(|key| {
                self.declared(key)
                    .map(|declared| (key.clone(), declared.clone()))
            })
            .collect();
        for (key, declared) in &pins {
            self.raise(key, declared);
        }
        loop {
            let mut changed = false;
            let finals = self.finals();
            for edge in &edges {
                if let Some(upper) = finals.get(&edge.upper) {
                    changed |= self.raise(&edge.lower, upper);
                }
            }
            for leaves in statements.values() {
                let mut group: Scope = Some(Vec::new());
                let mut first = true;
                for leaf in leaves {
                    let value = finals.get(*leaf).cloned().unwrap_or(None);
                    group = if first { value } else { widen(&group, &value) };
                    first = false;
                }
                for leaf in leaves {
                    changed |= self.raise(leaf, &group);
                }
            }
            for group in fields.values() {
                if group.iter().any(|&field| finals.get(field) == Some(&None)) {
                    for field in group {
                        changed |= self.raise(field, &None);
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}

/// The common ancestor of two modules.
pub fn lca(a: &[String], b: &[String]) -> ModPath {
    a.iter()
        .zip(b)
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.clone())
        .collect()
}

/// What one session's dead-code and reachability analyses would say once `finals` apply.
struct Session<'a> {
    graph: &'a Graph,
    edges: &'a [Edge],
    index: BTreeMap<&'a str, usize>,
    narrowed: Vec<bool>,
    export: Vec<bool>,
    reach: Vec<bool>,
}

impl<'a> Session<'a> {
    fn new(
        facts: &'a CrateFacts,
        decls: &BTreeMap<String, Decl>,
        finals: &BTreeMap<String, Scope>,
        module_decl: &BTreeMap<ModPath, String>,
    ) -> Self {
        let graph = &facts.graph;
        let index = node_keys(graph);
        let narrowed_key = |key: &str| {
            decls
                .get(key)
                .is_some_and(|decl| finals.get(key) != Some(&decl.declared))
        };
        let narrowed: Vec<bool> = graph
            .nodes
            .iter()
            .map(|node| node.key.as_deref().is_some_and(narrowed_key))
            .collect();
        // A module chain is intact when no module on it narrowed.
        let chain_intact: Vec<bool> = graph
            .modules
            .iter()
            .map(|module| {
                (1..=module.len()).all(|len| {
                    module_decl
                        .get(&module[..len])
                        .is_none_or(|key| !narrowed_key(key))
                })
            })
            .collect();
        let mut session = Self {
            graph,
            edges: &facts.edges,
            index,
            narrowed,
            export: vec![false; graph.nodes.len()],
            reach: vec![false; graph.nodes.len()],
        };
        session.fixpoint(&chain_intact);
        session
    }

    fn node(&self, key: &str) -> Option<usize> {
        self.index.get(key).copied()
    }

    fn fixpoint(&mut self, chain_intact: &[bool]) {
        loop {
            let mut changed = false;
            for (index, node) in self.graph.nodes.iter().enumerate() {
                if self.narrowed[index] {
                    continue;
                }
                if !self.export[index] && node.level >= 3 {
                    let exported = match node.parent {
                        Some(parent) => self.export[parent as usize],
                        None => {
                            (node.level == 4
                                && chain_intact
                                    .get(node.module as usize)
                                    .copied()
                                    .unwrap_or(false))
                                || node.key.as_deref().is_some_and(|key| {
                                    self.edges.iter().any(|edge| {
                                        edge.lower == key
                                            && matches!(
                                                edge.why,
                                                EdgeKind::Reexport | EdgeKind::Glob
                                            )
                                            && self
                                                .node(&edge.upper)
                                                .is_some_and(|upper| self.export[upper])
                                    })
                                })
                        }
                    };
                    if exported {
                        self.export[index] = true;
                        changed = true;
                    }
                }
                if !self.reach[index] && node.level >= 2 {
                    let reached = self.export[index]
                        || match (node.parent, node.unsolved) {
                            (Some(parent), _) => self.reach[parent as usize],
                            (None, Some((first, second))) => {
                                first.is_none_or(|item| self.reach[item as usize])
                                    && second.is_none_or(|item| self.reach[item as usize])
                            }
                            (None, None) => node.key.as_deref().is_some_and(|key| {
                                self.edges.iter().any(|edge| {
                                    edge.lower == key
                                        && edge.why == EdgeKind::Reach
                                        && self
                                            .node(&edge.upper)
                                            .is_some_and(|upper| self.reach[upper])
                                })
                            }),
                        };
                    if reached {
                        self.reach[index] = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// rustc's liveness: seeds, marking edges, and trait impls that become live once their
    /// trait (item) and self type are.
    fn live(&self, seed: impl Fn(usize) -> bool) -> Vec<bool> {
        let graph = self.graph;
        let mut out: Vec<Vec<u32>> = vec![Vec::new(); graph.nodes.len()];
        for (from, to) in &graph.edges {
            out[*from as usize].push(*to);
        }
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
        for (index, node) in graph.nodes.iter().enumerate() {
            if let Some(parent) = node.parent
                && node.field
            {
                children[parent as usize].push(index);
            }
        }
        let mut live = vec![false; graph.nodes.len()];
        let mut queue: VecDeque<usize> = (0..graph.nodes.len())
            .filter(|&index| seed(index))
            .collect();
        for index in &queue {
            live[*index] = true;
        }
        loop {
            while let Some(index) = queue.pop_front() {
                let mark = |target: usize, live: &mut Vec<bool>, queue: &mut VecDeque<usize>| {
                    if !live[target] {
                        live[target] = true;
                        queue.push_back(target);
                    }
                };
                for target in &out[index] {
                    mark(*target as usize, &mut live, &mut queue);
                }
                if graph.nodes[index].repr_fields_live {
                    for child in &children[index] {
                        mark(*child, &mut live, &mut queue);
                    }
                }
            }
            let mut progressed = false;
            for (index, node) in graph.nodes.iter().enumerate() {
                if live[index] {
                    continue;
                }
                if let Some((first, second)) = node.unsolved
                    && first.is_none_or(|item| live[item as usize])
                    && second.is_none_or(|item| live[item as usize])
                {
                    live[index] = true;
                    queue.push_back(index);
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        live
    }

    fn seed_before(&self, index: usize) -> bool {
        let node = &self.graph.nodes[index];
        node.seed || node.level >= 2
    }

    fn seed_after(&self, index: usize) -> bool {
        self.graph.nodes[index].seed || self.reach[index]
    }

    /// The narrowed declarations that keep node `index` from being reachable and exported as
    /// before, nearest first: the node itself; then its parents and their module chains; then
    /// everything it was reachable or exported through. Only the nearest non-empty layer is
    /// returned, so that one round keeps no more than it must; a later round reaches the next
    /// layer if the nearer one did not suffice.
    fn blockers(
        &self,
        index: usize,
        module_decl: &BTreeMap<ModPath, String>,
        is_narrowed: &dyn Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let own = |current: usize, out: &mut BTreeSet<String>| {
            if self.narrowed[current]
                && let Some(key) = &self.graph.nodes[current].key
            {
                out.insert(key.clone());
            }
        };
        let chain = |current: usize, out: &mut BTreeSet<String>| {
            let node = &self.graph.nodes[current];
            if let Some(module) = self.graph.modules.get(node.module as usize) {
                for len in 1..=module.len() {
                    if let Some(key) = module_decl.get(&module[..len])
                        && is_narrowed(key)
                    {
                        out.insert(key.clone());
                    }
                }
            }
        };
        let mut out = BTreeSet::new();
        own(index, &mut out);
        if !out.is_empty() {
            return out;
        }
        let mut current = Some(index);
        while let Some(at) = current {
            own(at, &mut out);
            chain(at, &mut out);
            current = self.graph.nodes[at].parent.map(|parent| parent as usize);
        }
        if !out.is_empty() {
            return out;
        }
        let mut seen = BTreeSet::new();
        let mut stack = vec![index];
        while let Some(current) = stack.pop() {
            if !seen.insert(current) {
                continue;
            }
            own(current, &mut out);
            chain(current, &mut out);
            let node = &self.graph.nodes[current];
            if let Some(key) = &node.key {
                for edge in self.edges {
                    if edge.lower == *key
                        && matches!(
                            edge.why,
                            EdgeKind::Reexport | EdgeKind::Glob | EdgeKind::Reach
                        )
                        && let Some(upper) = self.node(&edge.upper)
                    {
                        stack.push(upper);
                    }
                }
            }
            if let Some(parent) = node.parent {
                stack.push(parent as usize);
            }
            if let Some((first, second)) = node.unsolved {
                stack.extend(first.map(|item| item as usize));
                stack.extend(second.map(|item| item as usize));
            }
        }
        out
    }
}

/// A bound on solver rounds. Each round pins at least one declaration, so it is never reached.
const MAX_ROUNDS: usize = 10_000;

/// `a` is strictly narrower than `b`.
pub fn narrower(a: &Scope, b: &Scope) -> bool {
    match (a, b) {
        (_, None) => a.is_some(),
        (None, Some(_)) => false,
        (Some(a), Some(b)) => a.len() > b.len() && a.starts_with(b),
    }
}

#[cfg(test)]
mod tests {
    use super::{lca, narrower, render, widen};

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|&segment| segment.to_owned()).collect()
    }

    #[test]
    fn scopes() {
        assert_eq!(lca(&path(&["a", "b"]), &path(&["a", "c"])), path(&["a"]));
        assert_eq!(
            widen(&Some(path(&["a", "b"])), &Some(path(&["a"]))),
            Some(path(&["a"]))
        );
        assert_eq!(None, widen(&Some(path(&["a"])), &None));
        assert!(narrower(&Some(path(&["a"])), &None));
        assert!(narrower(&Some(path(&["a", "b"])), &Some(path(&["a"]))));
        assert!(!narrower(&Some(path(&["a"])), &Some(path(&["a"]))));
        assert!(!narrower(&None, &Some(path(&[]))));
    }

    #[test]
    fn rendering() {
        let module = path(&["a", "b"]);
        assert_eq!("pub", render(&None, &module));
        assert_eq!("private", render(&Some(path(&["a", "b"])), &module));
        assert_eq!("pub(super)", render(&Some(path(&["a"])), &module));
        assert_eq!("pub(crate)", render(&Some(path(&[])), &module));
        assert_eq!(
            "pub(in crate::a)",
            render(&Some(path(&["a"])), &path(&["a", "b", "c"]))
        );
    }
}
