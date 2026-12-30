//! Internal shape of a loaded sport definition: compiled expressions with
//! their file locations, families, state, derived values, graphic templates
//! and actions. Built by `load`, consumed by `layout` and `rules`.

use super::error::Span;
use super::expr::{Compiled, Node, Ty};
use super::{Basis, Citation};
use crate::field::{MarkingClass, SurfaceRef};
use crate::scene::{GraphicId, Plane};

/// A compiled expression plus where it came from, so runtime and load-time
/// failures can be located.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Comp {
    pub node: Node,
    pub ty: Ty,
    /// Dotted TOML path of the expression (`derived.goal_x`).
    pub key: String,
    /// The expression source as parsed.
    pub src: String,
    /// Span of the TOML value in the file.
    pub span: Span,
    /// The TOML value was a single-line quoted string without escapes, so
    /// byte offset `o` in `src` is file offset `span.start + 1 + o`.
    pub simple: bool,
}

impl Comp {
    /// File offset of byte offset `o` into the expression source.
    pub(crate) fn file_offset(&self, o: usize) -> usize {
        if self.simple {
            self.span.start + 1 + o.min(self.src.len())
        } else {
            self.span.start
        }
    }

    /// File offset of a 1-based character column inside the expression.
    pub(crate) fn file_offset_of_col(&self, col: u32) -> usize {
        let chars = usize::try_from(col.saturating_sub(1)).unwrap_or(0);
        let byte = self
            .src
            .char_indices()
            .nth(chars)
            .map_or(self.src.len(), |(b, _)| b);
        self.file_offset(byte)
    }

    pub(crate) fn from_compiled(
        c: Compiled,
        key: &str,
        src: &str,
        span: Span,
        simple: bool,
    ) -> Self {
        Comp {
            node: c.node,
            ty: c.ty,
            key: key.to_owned(),
            src: src.to_owned(),
            span,
            simple,
        }
    }

    /// A synthesised expression (for example the default ordinal `i`).
    pub(crate) fn synthetic(node: Node, ty: Ty, key: &str, span: Span) -> Self {
        Comp {
            node,
            ty,
            key: key.to_owned(),
            src: String::new(),
            span,
            simple: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PointComp {
    pub x: Comp,
    pub y: Comp,
    pub key: String,
    pub span: Span,
}

/// The keys of `shape = "arc"` (docs/SPEC.md §9.3.1), shared by families
/// and graphic templates: `centre` and `width` are lengths, `radius` a
/// length, `start` and `sweep` numbers (radians).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ArcComp {
    pub centre: PointComp,
    pub radius: Comp,
    pub start: Comp,
    pub sweep: Comp,
    pub width: Comp,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FamilyShape {
    Stripe {
        a: PointComp,
        b: PointComp,
        width: Comp,
    },
    Rect {
        x_min: Comp,
        x_max: Comp,
        y_min: Comp,
        y_max: Comp,
    },
    Polygon {
        vertices: Vec<PointComp>,
        key: String,
        span: Span,
    },
    Arc(ArcComp),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FamilyDef {
    pub id: String,
    pub label: String,
    pub class: MarkingClass,
    pub count: Option<u32>,
    pub count_j: Option<u32>,
    pub when: Option<Comp>,
    pub ordinal: Option<Comp>,
    pub shape: FamilyShape,
    /// Ground, or a plane whose `(u, v)` the shape is written in.
    pub surface: SurfaceRef,
    /// The live verifier may sample these markings (default true).
    pub verify: bool,
    pub key: String,
    pub span: Span,
    pub id_span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ConstDef {
    pub name: String,
    pub ty: Ty,
    pub value: f64,
    pub basis: Option<Basis>,
    pub cite: Option<Citation>,
    pub note: Option<String>,
    /// References no other constant.
    pub literal: bool,
}

/// A state variable or an action parameter.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VarDecl {
    pub name: String,
    pub ty: Ty,
    pub integer: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StateDecl {
    pub var: VarDecl,
    pub initial: f64,
}

/// One `[parameter.<name>]` (docs/SPEC.md §9.3.1): a typed, cited constant
/// with a default, whose value a preset, a venue file or a command-line
/// override may set within its declaration. Its slot in the constant array
/// is its index in the parameter list (parameters come first).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParamDef {
    pub decl: VarDecl,
    pub default: f64,
    pub basis: Option<Basis>,
    pub cite: Option<Citation>,
    pub note: Option<String>,
    /// Dotted TOML path (`parameter.lane_pitch`).
    pub key: String,
    /// Span of the declaration table, where override errors are reported.
    pub span: Span,
}

/// One `[preset.<name>]`: parameter values, every one already checked
/// against its declaration. `(parameter index, value)`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PresetDef {
    pub name: String,
    pub values: Vec<(usize, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DerivedDef {
    pub name: String,
    pub comp: Comp,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AnchorComp {
    pub x: Comp,
    pub y: Comp,
    pub heading: Comp,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StripeTemplate {
    pub a: PointComp,
    pub b: PointComp,
    pub width: Comp,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TemplateShape {
    Stripe(Box<StripeTemplate>),
    Area {
        vertices: Vec<PointComp>,
        /// `area.image` (graphics files only, docs/SPEC.md §9.5).
        image: Option<Box<ImageComp>>,
    },
    Arc(Box<ArcComp>),
    Outline(Box<OutlineTemplate>),
}

/// `shape = "outline"` (schema 2): the polygon and the band width.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OutlineTemplate {
    pub vertices: Vec<PointComp>,
    pub width: Comp,
}

/// `image = { id, x_min, x_max, y_min, y_max }` on an area (docs/SPEC.md
/// §9.5): the image id as written and the rectangle's four lengths.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ImageComp {
    pub id: crate::scene::ImageId,
    pub x_min: Comp,
    pub x_max: Comp,
    pub y_min: Comp,
    pub y_max: Comp,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GraphicTemplate {
    pub id: GraphicId,
    pub name: String,
    /// `graphic[i]`, and the span of the table, where errors found after
    /// evaluation are located.
    pub key: String,
    pub span: Span,
    pub plane: Plane,
    /// Ground, or the plane the anchor and shape are on (schema 2).
    pub surface: SurfaceRef,
    /// The graphic's own `wrong_limit`, metres (schema 2), at most the
    /// sport's.
    pub wrong_limit_m: Option<f64>,
    pub visible: Comp,
    pub take_fade_frames: u32,
    pub anchor: Option<AnchorComp>,
    pub shape: TemplateShape,
    pub colour: [Comp; 3],
    pub opacity: Comp,
    pub texture_through: Comp,
    pub edge_px: Comp,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActionDef {
    pub name: String,
    pub params: Vec<VarDecl>,
    pub require: Option<Comp>,
    /// (state variable index, new value).
    pub set: Vec<(usize, Comp)>,
}
