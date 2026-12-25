For Metta, I would design a retained-mode UI framework as a native OS subsystem rather than simply porting the conventional widget toolkit architecture.

This gives you the opportunity to design window management, rendering, input routing, animation and inter-process surface composition as coherent parts of the system, without inheriting the historical baggage of Win32, GTK or Qt.

I'd aim for something combining the architectural simplicity of BeOS, the composition model of Core Animation, and the rendering efficiency of modern GPU-driven UI frameworks.

## **1. High-level architecture**

The most important architectural decision is to **separate the widget hierarchy, visual hierarchy and system composition hierarchy**. They serve different purposes and should not be forced into a single universal tree.

## **2. Existing frameworks worth studying**

| Framework            | Particularly interesting aspect                    |
| -------------------- | -------------------------------------------------- |
| BeOS Interface Kit   | Application/window threading and messaging         |
| Apple AppKit         | Responder chain and view hierarchy                 |
| Apple Core Animation | Retained layers and independent animation          |
| Flutter              | Separation of widgets, elements and render objects |
| WPF                  | Dependency properties and retained visual trees    |
| Slint                | Rust integration and reactive properties           |
| Xilem / Masonry      | Modern Rust widget architecture                    |
| Servo WebRender      | GPU-oriented rendering and scene management        |
| Qt Quick             | Scene graph and rendering thread separation        |
| Fuchsia Flatland     | Cross-process scene composition                    |

I would particularly study **Masonry, Core Animation and Flatland** before settling on the architecture.

## **3. Three independent trees**

### **Widget tree**

Owns application-facing behaviour:

- Layout and sizing.
- Event handling.
- Focus and keyboard navigation.
- Accessibility semantics.
- Widget state and styling.
- Parent-child relationships.

### **Visual tree**

Owns the actual graphical representation. A button might produce a rounded rectangle, a text run, an icon and a focus indicator.

Visual nodes need not correspond one-to-one with widgets. They can exist independently of widgets, which makes custom graphical interfaces, transitions and animations much easier.

### **Composition tree**

Owned by the system compositor. Contains surfaces, window decorations, cursors, overlays, transformations and potentially independently animated layers.

An application should not need to understand the global composition tree.

## **4. Retained objects and ownership**

I would avoid representing the UI as a collection of `Rc<RefCell<dyn Widget>>` objects.

Instead, use arena-allocated nodes with generational handles.

```
pub struct Ui {
    widgets: Arena<WidgetNode>,
    visuals: Arena<VisualNode>,
    root: WidgetId,
    dirty: DirtySet,
}

pub struct WidgetNode {
    parent: Option<WidgetId>,
    children: Vec<WidgetId>,
    widget: Box<dyn Widget>,
    layout: LayoutState,
    flags: DirtyFlags,
}
```

The framework owns the tree. Widgets receive temporary, restricted contexts through which they interact with it.

```
pub trait Widget {
    fn event(
        &mut self,
        cx: &mut EventContext,
        event: &Event,
    );

    fn layout(
        &mut self,
        cx: &mut LayoutContext,
        constraints: Constraints,
    ) -> Size;

    fn paint(
        &mut self,
        cx: &mut PaintContext,
    );

    fn semantics(
        &self,
        cx: &mut SemanticsContext,
    ) {}
}
```

This gives you explicit ownership, predictable lifetimes, no reference cycles, centralised invalidation and opportunities for cache-friendly storage.

The `paint()` method updates retained visual content rather than immediately issuing GPU commands.

## **5. Invalidation and frame lifecycle**

A retained-mode framework should perform work in response to changes, rather than continuously rebuilding everything.

Each node has independent invalidation flags.

```
bitflags! {
    pub struct DirtyFlags: u8 {
        const LAYOUT    = 1 << 0;
        const PAINT     = 1 << 1;
        const COMPOSITE = 1 << 2;
        const SEMANTICS = 1 << 3;
        const HIT_TEST  = 1 << 4;
    }
}
```

| Change                   | Required work                              |
| ------------------------ | ------------------------------------------ |
| Button background colour | Paint                                      |
| Button text              | Layout if metrics change, paint, semantics |
| Window opacity           | Composition                                |
| Window position          | Composition                                |
| Container padding        | Layout, paint                              |
| Focus change             | Paint, semantics                           |
| Layer rotation           | Composition, hit testing                   |

A completely static application should consume essentially no CPU or GPU time for UI rendering.

## **6. Layout system**

I would use a constraint-based measure-and-arrange model, similar to Flutter's box layout.

```
pub struct Constraints {
    pub min: Size,
    pub max: Size,
}
```

The fundamental rules are:

- Constraints flow down.
- Sizes flow up.
- Parents determine child positions.

Start with a small set of composable layout primitives:

| Primitive     | Purpose                            |
| ------------- | ---------------------------------- |
| `Row`         | Horizontal arrangement             |
| `Column`      | Vertical arrangement               |
| `Stack`       | Overlapping children               |
| `Grid`        | Two-dimensional arrangement        |
| `Padding`     | Insets                             |
| `Align`       | Positioning within available space |
| `Flex`        | Proportional allocation            |
| `Scroll`      | Scrollable viewport                |
| `VirtualList` | Large virtualised collections      |

Avoid implementing a general-purpose constraint solver initially. Most application interfaces do not require one, and it complicates incremental layout considerably.

## **7. Rendering model**

Given your intention to support VideoCore first and eventually provide a modern graphics API with 3D and compute, I would make the UI renderer independent of the underlying graphics backend.

The retained scene might look like this:

```
pub enum Primitive {
    Rect(Rect, Brush),
    RoundedRect(RoundedRect, Brush),
    Path(PathId, Brush),
    Image(ImageId, Rect),
    GlyphRun(GlyphRunId),
    Surface(SurfaceId),
}

pub struct VisualNode {
    transform: Affine2D,
    opacity: f32,
    clip: Option<Clip>,
    content: Vec<Primitive>,
    children: Vec<VisualId>,
}
```

The renderer traverses the scene, resolves transformations and clipping, determines visibility, batches compatible primitives and submits GPU work.

There are several interesting approaches:

| Approach                       | Trade-off                                             |
| ------------------------------ | ----------------------------------------------------- |
| CPU rasterisation              | Simple initial implementation                         |
| GPU tessellation               | Portable and conventional                             |
| Analytic GPU rendering         | Excellent for rectangles, borders and rounded corners |
| Compute-based vector rendering | Powerful, but requires more capable hardware          |
| Cached texture layers          | Efficient for complex static content                  |

I would start with analytic GPU primitives, glyph atlases and cached textures, adding more advanced path rendering later. A Vello-style compute renderer is interesting, but I would not make it a prerequisite for the framework.

## **8. Input and event routing**

Use a routed event model with three phases.

The compositor determines which window receives input. The application performs its own hit testing against the visual tree and routes the resulting event through the widget hierarchy.

First-class concepts should include pointer capture, focus scopes, modal scopes, keyboard shortcuts, gesture recognition, drag and drop, and IME integration.

Commands should be distinct from raw input events. A `Copy` command, for example, can originate from a keyboard shortcut, menu item or accessibility action without the receiving widget needing to know which.

## **9. Native Rust application API**

Retained mode does not imply that application code must be imperative. You can support both imperative construction and declarative syntax over the same retained core.

For example, an illustrative builder API:

```
let counter = State::new(0);

let window = Window::new("Counter")
    .content(
        Column::new()
            .spacing(12.0)
            .child(
                Label::new(counter.map(|n| {
                    format!("Count: {n}")
                }))
            )
            .child(
                Button::new("Increment")
                    .on_click(counter.action(|n| *n += 1))
            )
            .padding(16.0)
    );
```

Unlike React-style reconciliation, the widget objects can remain stable. Reactive properties notify their subscribers and invalidate the affected nodes directly.

I would keep reactive properties optional at the core level. They are a convenient application programming abstraction, not a requirement for implementing widgets.

## **10. Process and threading model**

This is where designing the OS and UI framework together becomes particularly valuable.

For Vesper's capability-based architecture, surfaces could themselves be capability-backed objects with independently delegatable rights.

```
SurfaceRights::PRESENT
SurfaceRights::EMBED
SurfaceRights::TRANSFORM
SurfaceRights::READBACK
```

That would enable secure cross-process embedding of UI content without granting the embedding application unrestricted access to the embedded application's memory or pixels.

I'd also make scene updates transactional, so multiple changes can become visible atomically.

## **11. Suggested crate organisation**

```
ui/
├── ui-core          # Widget lifecycle, handles, contexts
├── ui-layout        # Layout primitives
├── ui-scene         # Retained visual scene
├── ui-render        # Scene rendering
├── ui-text          # Shaping, fonts, glyph caching
├── ui-input         # Events, focus, gestures
├── ui-reactive      # Observable properties
├── ui-widgets       # Standard controls
├── ui-theme         # Styling and design tokens
├── ui-platform      # Native OS integration
└── ui               # Public facade
```

Keep the compositor protocol separate from these crates. A game or another toolkit should be able to communicate with the compositor without depending on your widget framework.

## **12. The fundamental design choices**

Before implementing anything, I think we should settle five architectural questions.

| Decision          | Options                                     | My preference               |
| ----------------- | ------------------------------------------- | --------------------------- |
| Widget identity   | Persistent objects / reconciliation         | Persistent objects          |
| State propagation | Explicit / reactive / rebuild               | Explicit core, reactive API |
| Rendering         | Retained primitives / display lists / both  | Both                        |
| Composition       | Client-side / server-side / hybrid          | Hybrid                      |
| Styling           | CSS-like / typed properties / theme objects | Typed properties and themes |

The composition decision is particularly significant. There are three possible models:

**A. Surface-based**

Applications render complete surfaces; compositor combines them.

**B. Server-side scene graph**

Applications submit graphical primitives to a system rendering service.

**C. Hybrid**

Applications render their content but expose independently composable layers.

I'd choose **C**, allowing the compositor to animate, transform and compose application layers independently, while keeping widget behaviour and most rendering inside the application.

All of the APIs above are preliminary sketches, not yet validated against Vesper's actual object model.

I think the best starting point for our design discussion is the **retained visual tree and composition protocol**, rather than widgets. Once we establish what a visual object is, how it is owned, how it changes and how it is presented, we can build a widget framework on top without prematurely coupling the two.
