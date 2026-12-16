#![doc = " GRAPH-ROLE-1: roles are declared or inherited; they are never inferred."]
#![doc = ""]
#![doc = " This file has no dependencies so it compiles unchanged in every"]
#![doc = " configuration of this crate. The wire encoding lives in the sibling"]
#![doc = " `concept_role_wire` module."]

macro_rules! define_concept_role {
    (
        $(#[$enum_meta:meta])*
        pub enum ConceptRole {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident,
            )+
        }
    ) => {
        $(#[$enum_meta])*
        pub enum ConceptRole {
            $(
                $(#[$variant_meta])*
                $variant,
            )+
        }
    };
}

define_concept_role! {
    #[doc = " Semantic role of an ordinary concept, independent of lifecycle presence."]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum ConceptRole {
        #[doc = " A persistent thing."]
        Thing,
        #[doc = " A concept that occurs, runs or terminates in time."]
        Happening,
    }
}

#[doc = " A role contract cannot be weakened by specialization."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleConflict {
    #[doc = " Parents supply different roles."]
    Inherited,
    #[doc = " A declaration contradicts its parents."]
    Declared,
}

impl ConceptRole {
    #[doc = " GRAPH-ROLE-1: meet every parent contract before accepting a declaration."]
    #[doc = " With no declaration or parent, the documented default is `Thing`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses conflicting parents or a declaration that contradicts them."]
    pub fn resolve(declared: Option<Self>, inherited: &[Self]) -> Result<Self, RoleConflict> {
        let mut parent = None;
        for role in inherited {
            if parent.is_some_and(|previous| previous != *role) {
                return Err(RoleConflict::Inherited);
            }
            parent = Some(*role);
        }
        match (declared, parent) {
            (Some(local), Some(parent)) if local != parent => Err(RoleConflict::Declared),
            _ => Ok(declared.or(parent).unwrap_or(Self::Thing)),
        }
    }
}
