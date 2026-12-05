//! Navigation and bounded override IR structures for Widget UX contracts.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::{WholeNumber, present_non_null};
use crate::widget_ux::{
    ArtifactRef, WidgetFieldControl, WidgetFilterValue, WidgetText, ZenCondition,
};

/// A typed navigation item with an authorization requirement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetNavigationItem {
    /// Stable navigation item id.
    pub item_id: String,
    /// Localized item label.
    pub label: WidgetText,
    /// Closed destination kind.
    pub destination: WidgetNavigationDestination,
    /// Capability required to show or follow the item; never a grant.
    pub required_capability: String,
    /// Boolean condition required to show the item.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ZenCondition")]
    pub visible_when: Option<ZenCondition>,
}

/// Supported navigation destinations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WidgetNavigationDestination {
    /// A page declared in this UX contract.
    Page {
        page_id: String,
        /// Values supplied to the destination page's declared context.
        parameters: BTreeMap<String, WidgetFilterValue>,
    },
    /// A typed object destination with its exact entity and read binding.
    Object {
        object: ArtifactRef,
        data_binding_id: String,
    },
    /// A finite host-native projection over the exact bound object.
    NativeProjection {
        projection: WidgetNativeProjection,
        data_binding_id: String,
    },
}

/// Host-native projections available to Widget UX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WidgetNativeProjection {
    /// Inspect an object and its declared properties.
    ObjectInspector,
    /// Read the object's execution history.
    History,
    /// Explain the object's decision provenance.
    Why,
    /// Inspect the capabilities required for the object.
    Permissions,
}

/// One bounded override of a composed baseline component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetOverride {
    /// Existing component semantic id; orphan targets are checker errors.
    pub target_semantic_id: String,
    /// Closed customization operation.
    pub value: WidgetOverrideValue,
}

/// Bounded override vocabulary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WidgetOverrideValue {
    /// Replace localized label text.
    Label { value: WidgetText },
    /// Change sibling order.
    Order { value: WholeNumber },
    /// Change grouping label.
    Grouping { value: String },
    /// Add or replace a visibility condition.
    Visibility { condition: ZenCondition },
    /// Select a supported control.
    Control { control: WidgetFieldControl },
    /// Select an action placement by id.
    ActionPlacement { placement_id: String },
}
