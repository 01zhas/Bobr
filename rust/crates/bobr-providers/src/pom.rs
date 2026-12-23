//! Which files a driver artifact needs: its POM, the parents and the imported lists of versions.
//! Ported from `MavenArtifactVersion.loadPOM`, `DriverLibraryMavenArtifact.getDependencies` and
//! `DriverDependencies`. All artifacts are read from the given repository: repositories which a
//! POM names are not asked.

use std::collections::HashMap;
use std::rc::Rc;

use bobr_core::Error;
use roxmltree::Node;

use crate::maven::{Artifact, bad, plain};
use crate::range::Range;

/// How deep parents, imports and properties may refer to each other.
const DEPTH: usize = 32;
/// The largest number of dependencies of one driver.
const LIMIT: usize = 1000;

#[derive(Debug, Default)]
pub struct Resolved {
    /// The artifact and what it needs, each with a concrete version.
    pub libraries: Vec<Artifact>,
    /// What the repository does not have or cannot be read.
    pub missing: Vec<String>,
}

#[derive(Clone, Debug)]
struct Dependency {
    group: String,
    artifact: String,
    classifier: Option<String>,
    kind: String,
    version: String,
    scope: Option<String>,
    optional: bool,
    exclusions: Vec<(String, String)>,
}

#[derive(Default)]
struct Profile {
    properties: HashMap<String, String>,
    management: Vec<Dependency>,
    dependencies: Vec<Dependency>,
}

#[derive(Default)]
struct Pom {
    group: String,
    artifact: String,
    version: String,
    parent: Option<Rc<Pom>>,
    /// The active ones only.
    profiles: Vec<Profile>,
    imports: Vec<Rc<Pom>>,
}

impl Pom {
    fn chain(&self) -> impl Iterator<Item = &Pom> {
        std::iter::successors(Some(self), |pom| pom.parent.as_deref())
    }

    /// Replaces `${name}`; an unknown name stays as it is.
    fn evaluate(&self, value: &str, depth: usize) -> String {
        let mut result = String::new();
        let mut rest = value;
        while let Some((before, after)) = rest.split_once("${") {
            let Some((name, after)) = after.split_once('}') else {
                break;
            };
            result.push_str(before);
            match self.property(name).filter(|_| depth < DEPTH) {
                Some(found) => result.push_str(&self.evaluate(&found, depth + 1)),
                None => result.push_str(&format!("${{{name}}}")),
            }
            rest = after;
        }
        result.push_str(rest);
        result.trim().to_owned()
    }

    fn property(&self, name: &str) -> Option<String> {
        match name {
            "project.version" => Some(self.version.clone()),
            "project.parent.version" => self.parent.as_ref().map(|p| p.version.clone()),
            "project.groupId" => Some(self.group.clone()),
            "project.artifactId" => Some(self.artifact.clone()),
            name => self
                .chain()
                .flat_map(|pom| &pom.profiles)
                .find_map(|profile| profile.properties.get(name).cloned()),
        }
    }

    /// What `dependencyManagement` says of a dependency, here, in the imports and in the parents.
    fn managed(&self, like: &Dependency) -> Option<&Dependency> {
        self.profiles
            .iter()
            .flat_map(|profile| &profile.management)
            .find(|d| {
                d.group == like.group
                    && d.artifact == like.artifact
                    && d.kind == like.kind
                    && d.classifier == like.classifier
            })
            .or_else(|| self.imports.iter().find_map(|pom| pom.managed(like)))
            .or_else(|| self.parent.as_ref().and_then(|pom| pom.managed(like)))
    }

    fn dependencies(&self) -> impl Iterator<Item = &Dependency> {
        self.chain()
            .flat_map(|pom| &pom.profiles)
            .flat_map(|profile| &profile.dependencies)
    }
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|c| c.tag_name().name() == name)
}

fn text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(node, name).map(|c| c.text().unwrap_or_default().trim())
}

fn list<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    child(node, name)
        .into_iter()
        .flat_map(|list| list.children().filter(Node::is_element))
}

struct Loader<'f> {
    repository: &'f str,
    /// The version of Java which runs the driver, for profiles which ask for one.
    java: &'f str,
    fetch: &'f mut dyn FnMut(&str) -> Result<Vec<u8>, Error>,
    cache: HashMap<(Artifact, bool), Rc<Pom>>,
    missing: Vec<String>,
}

impl Loader<'_> {
    /// Chooses the version of `asked` and reads its POM. A failure is noted in `missing`.
    fn find(
        &mut self,
        mut asked: Artifact,
        optional: bool,
        depth: usize,
    ) -> Option<(Artifact, Rc<Pom>)> {
        let name = format!("{}:{}:{}", asked.group, asked.artifact, asked.version);
        let found = self.load(&mut asked, optional, depth);
        match found {
            Ok(pom) => Some((asked, pom)),
            Err(error) => {
                self.missing.push(format!("{name}: {error}"));
                None
            }
        }
    }

    fn load(
        &mut self,
        asked: &mut Artifact,
        optional: bool,
        depth: usize,
    ) -> Result<Rc<Pom>, Error> {
        if depth > DEPTH || self.cache.len() > LIMIT {
            return Err(bad("Too many dependencies"));
        }
        let parts = [&asked.group, &asked.artifact];
        if !parts.into_iter().chain(&asked.classifier).all(|p| plain(p)) {
            return Err(bad("Not a Maven artifact"));
        }
        asked.version = asked.concrete_version(self.repository, &mut *self.fetch)?;
        let key = (asked.clone(), optional);
        if let Some(pom) = self.cache.get(&key) {
            return Ok(pom.clone());
        }
        let jar = asked.url(self.repository, &asked.version);
        let directory = jar.rsplit_once('/').map_or("", |(directory, _)| directory);
        let url = format!("{directory}/{}-{}.pom", asked.artifact, asked.version);
        let content = (self.fetch)(&url)?;
        let pom =
            Rc::new(self.parse(&String::from_utf8_lossy(&content), asked, optional, depth)?);
        self.cache.insert(key, pom.clone());
        Ok(pom)
    }

    fn parse(
        &mut self,
        xml: &str,
        of: &Artifact,
        optional: bool,
        depth: usize,
    ) -> Result<Pom, Error> {
        let options = roxmltree::ParsingOptions::default();
        let document = roxmltree::Document::parse_with_options(xml, options)
            .map_err(|_| bad("Unreadable POM"))?;
        let root = document.root_element();
        let mut pom = Pom {
            group: of.group.clone(),
            artifact: of.artifact.clone(),
            version: of.version.clone(),
            ..Pom::default()
        };
        let own = text(root, "version").map(str::to_owned);
        if let Some(parent) = child(root, "parent") {
            let part = |name| text(parent, name).filter(|t| !t.is_empty());
            if let (Some(group), Some(artifact), Some(version)) =
                (part("groupId"), part("artifactId"), part("version"))
            {
                pom.version = own.clone().unwrap_or_else(|| version.to_owned());
                let reference = Artifact {
                    group: group.to_owned(),
                    artifact: artifact.to_owned(),
                    classifier: part("classifier").map(str::to_owned),
                    version: version.to_owned(),
                };
                pom.parent = self.find(reference, false, depth + 1).map(|(_, pom)| pom);
            }
        } else if let Some(own) = own {
            pom.version = own;
        }
        self.profile(&mut pom, root, false, optional, depth);
        for profile in list(root, "profiles") {
            self.profile(&mut pom, profile, true, optional, depth);
        }
        pom.version = pom.evaluate(&pom.version, 0);
        Ok(pom)
    }

    /// Adds the profile of `element` to `pom` if it is active.
    fn profile(&mut self, pom: &mut Pom, element: Node, named: bool, optional: bool, depth: usize) {
        let mut active = !named;
        if let Some(activation) = child(element, "activation") {
            if let Some(value) = text(activation, "activeByDefault").filter(|t| !t.is_empty()) {
                active = is_true(value);
            }
            if let Some(jdk) = text(activation, "jdk").filter(|t| !t.is_empty()) {
                active = version_matches(self.java, jdk);
            }
            // as DBeaver: a property is not checked, "!name" counts as absent
            if child(activation, "property")
                .and_then(|p| text(p, "name"))
                .is_some_and(|name| name.starts_with('!'))
            {
                active = true;
            }
        }
        if !active {
            return;
        }
        let mut profile = Profile::default();
        for property in list(element, "properties") {
            profile.properties.insert(
                property.tag_name().name().to_owned(),
                property.text().unwrap_or_default().to_owned(),
            );
        }
        pom.profiles.push(profile);
        let at = pom.profiles.len() - 1;
        if let Some(management) = child(element, "dependencyManagement") {
            pom.profiles[at].management = self.list(pom, management, true, optional, depth);
        }
        pom.profiles[at].dependencies = self.list(pom, element, false, optional, depth);
    }

    /// The `dependencies` of `element`; `management` for those which only give versions.
    fn list(
        &mut self,
        pom: &mut Pom,
        element: Node,
        management: bool,
        optional: bool,
        depth: usize,
    ) -> Vec<Dependency> {
        let mut result = Vec::new();
        for node in list(element, "dependencies") {
            let value = |name| text(node, name).map(|t| pom.evaluate(t, 0));
            let (Some(group), Some(artifact)) = (value("groupId"), value("artifactId")) else {
                continue;
            };
            let mut dependency = Dependency {
                group,
                artifact,
                classifier: value("classifier"),
                kind: value("type")
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "jar".to_owned()),
                version: String::new(),
                scope: text(node, "scope")
                    .map(str::to_ascii_lowercase)
                    .filter(|scope| {
                        ["compile", "provided", "runtime", "test", "system", "import"]
                            .contains(&scope.as_str())
                    }),
                optional: false,
                exclusions: Vec::new(),
            };
            let managed = (!management)
                .then(|| pom.managed(&dependency).cloned())
                .flatten();
            let version = value("version");
            let scope = dependency
                .scope
                .clone()
                .or_else(|| managed.as_ref().and_then(|m| m.scope.clone()))
                .unwrap_or_else(|| "compile".to_owned());
            dependency.optional = !optional
                && match text(node, "optional") {
                    Some(value) => is_true(value),
                    None => managed.as_ref().is_some_and(|m| m.optional),
                };
            if management && scope == "import" {
                if let Some(version) = version {
                    let reference = Artifact {
                        group: dependency.group,
                        artifact: dependency.artifact,
                        classifier: dependency.classifier,
                        version,
                    };
                    if let Some((_, imported)) = self.find(reference, optional, depth + 1) {
                        pom.imports.push(imported);
                    }
                }
                continue;
            }
            let included = matches!(scope.as_str(), "compile" | "runtime")
                || (optional && scope == "provided");
            if !management && (dependency.optional || !included) {
                continue;
            }
            let Some(version) = version.or_else(|| managed.as_ref().map(|m| m.version.clone()))
            else {
                continue;
            };
            dependency.version = version;
            dependency.scope = Some(scope);
            dependency.exclusions = list(node, "exclusions")
                .map(|e| {
                    let part = |name| text(e, name).unwrap_or_default().to_owned();
                    (part("groupId"), part("artifactId"))
                })
                .chain(managed.into_iter().flat_map(|m| m.exclusions))
                .collect();
            result.push(dependency);
        }
        result
    }
}

fn is_true(value: &str) -> bool {
    value.eq_ignore_ascii_case("true")
}

/// `MavenArtifact.versionMatches`: note that a version without brackets allows every version.
fn version_matches(version: &str, spec: &str) -> bool {
    Range::parse(spec).is_some_and(|range| range.contains(version))
}

struct Item {
    artifact: Artifact,
    pom: Rc<Pom>,
    /// Of this item and of those which led to it.
    exclusions: Vec<(String, String)>,
    depth: usize,
}

/// The artifact and its dependencies. As DBeaver, one artifact may come in two versions, and a
/// dependency of type `pom` is not followed. Fails only when `root` itself cannot be read.
pub fn resolve(
    root: &Artifact,
    optional: bool,
    java: &str,
    repository: &str,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<Resolved, Error> {
    let mut loader = Loader {
        repository,
        java,
        fetch: &mut fetch,
        cache: HashMap::new(),
        missing: Vec::new(),
    };
    let mut artifact = root.clone();
    let pom = loader.load(&mut artifact, optional, 0)?;
    let mut found = Vec::new();
    // the key of the root holds the version which was asked for, those of others the concrete one
    let mut depths = HashMap::from([(root.clone(), (0, 0))]);
    found.push(Some(artifact.clone()));
    let item = Item {
        artifact,
        pom,
        exclusions: Vec::new(),
        depth: 0,
    };
    walk(&mut loader, &item, &mut depths, &mut found, &mut 0);
    let mut resolved = Resolved {
        libraries: Vec::new(),
        missing: loader.missing,
    };
    for artifact in found.into_iter().flatten() {
        if !resolved.libraries.contains(&artifact) {
            resolved.libraries.push(artifact);
        }
    }
    Ok(resolved)
}

/// Adds what `owner` needs. An artifact which is met again is followed only from a higher place.
fn walk(
    loader: &mut Loader,
    owner: &Item,
    depths: &mut HashMap<Artifact, (usize, usize)>,
    found: &mut Vec<Option<Artifact>>,
    count: &mut usize,
) {
    let mut children = Vec::new();
    for dependency in owner.pom.dependencies() {
        let excluded = owner.exclusions.iter().any(|(group, artifact)| {
            (group == "*" || *group == dependency.group)
                && (artifact == "*" || *artifact == dependency.artifact)
        });
        *count += 1;
        if excluded || *count > LIMIT {
            continue;
        }
        let reference = Artifact {
            group: dependency.group.clone(),
            artifact: dependency.artifact.clone(),
            classifier: dependency.classifier.clone(),
            version: dependency.version.clone(),
        };
        let Some((artifact, pom)) = loader.find(reference, false, 1) else {
            continue;
        };
        if dependency.kind == "pom" {
            continue;
        }
        let depth = owner.depth + 1;
        let first = match depths.get(&artifact) {
            Some(&(previous, at)) if previous > depth => {
                depths.insert(artifact.clone(), (depth, at));
                true
            }
            Some(_) => false,
            None => {
                depths.insert(artifact.clone(), (depth, found.len()));
                found.push(Some(artifact.clone()));
                true
            }
        };
        if first {
            let mut exclusions = owner.exclusions.clone();
            exclusions.extend(dependency.exclusions.iter().cloned());
            children.push(Item {
                artifact,
                pom,
                exclusions,
                depth,
            });
        }
    }
    for child in &children {
        // a higher place may have been found among the children of an earlier one
        if depths
            .get(&child.artifact)
            .is_some_and(|&(depth, _)| depth == child.depth)
        {
            walk(loader, child, depths, found, count);
        }
    }
}
