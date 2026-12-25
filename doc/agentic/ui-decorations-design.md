For Metta, I would recommend **server-owned window decorations by default, with composable client content inside the decoration area**. Neither pure server-side decorations nor pure client-side decorations are quite the architecture I would want for a new desktop operating system.

There is an opportunity to do something better than the existing systems, particularly given our previous decisions about Syna's retained-mode UI, independent UI and rendering worlds, compositor-owned animations, and Vesper's capability-based Surface model.

The important distinction is that **who defines a decoration, who renders it, who composites it, and who handles its interactions are four independent architectural decisions.** Existing windowing systems frequently conflate them.

## **1. How existing systems do it**

| System          | Decoration model                               | Rendering responsibility   | Customization |
| --------------- | ---------------------------------------------- | -------------------------- | ------------- |
| Classic Mac OS  | System-managed                                 | Window Manager             | Limited       |
| macOS / AppKit  | System toolkit, client-side                    | AppKit + system compositor | Extensive     |
| Windows Win32   | System-managed non-client area                 | USER32 / DWM / application | Extensive     |
| Windows WinUI   | Hybrid                                         | System + application       | Extensive     |
| X11             | Window manager decorations                     | Separate window manager    | WM-dependent  |
| Wayland / GNOME | Client-side                                    | GTK or application         | Extensive     |
| Wayland / KDE   | Negotiated, SSD preferred                      | KWin or application        | Extensive     |
| BeOS / Haiku    | Server-side                                    | `app_server` decorators    | System-wide   |
| AmigaOS         | System-managed                                 | Intuition                  | Moderate      |
| Plan 9 / rio    | Server-side                                    | Window manager             | Minimal       |
| SerenityOS      | Server-side                                    | WindowServer               | System-wide   |
| Android         | System-managed outer chrome, client toolbars   | System UI + application    | Extensive     |
| iOS / iPadOS    | System-managed presentation, client navigation | UIKit / system compositor  | Extensive     |

These are architectural classifications rather than exact descriptions of every rendering path. Modern systems frequently combine multiple approaches.

### **1.1. Traditional server-side decorations (SSD)**

![Haiku R1 für Retro-Hardware: Betriebssystem nutzt NewOS als hybriden Systemkernel - ComputerBase](https://images.openai.com/static-rsc-4/RZwtA48SEB3ex5eh7lC1TejgBxqfRxVaFxhxWxK5QunWtxczMEV2bklgaOrvlTb2qSl4LbBALccOtOU_N0LVo83VCDDsk5es6I3E6VfNHnvoGAaorSFmPCl-c1UufMOXC5zDWRlrNyC1Bx85XSurbvVl5VOKD7Q6KpSc7mYRmtA?purpose=inline)

Haiku — distinctive server-owned window tabs

![Is there a global setting to enable menu bars in all apps that support it? - Help - KDE Discuss](https://images.openai.com/static-rsc-4/VVal6hT8dGw583sXox2bwq0iHBOPXPYJ7DDxU1x3-tg0Ph8vDBv_jnQiTH45nnA-lDfNh4JvY-5xA9Obo-hpPeMQ0gc6PJJ8p3b-PSVEWiG1rcF7Igf6zFoym0OPvADi0gkeXP1cqmuyf1aFZCWez28dy09Ktwfrb-i0GRS1HhQ?purpose=inline)

KDE — conventional window frames

![](./image/ui-decorations-1-1.svg)

The application provides its content surface. The window manager surrounds it with decorations and independently handles their behavior.

**Haiku is particularly interesting for Metta.** Its decorator architecture makes the appearance of windows a replaceable system component rather than something baked into every application.

Advantages:

- Consistent appearance and behavior across all applications.
- Decorations remain responsive when an application hangs.
- Centralized resizing, moving, snapping and window management.
- Applications don't need to implement window management UI.
- System-wide theme changes work without application cooperation.
- Easier trusted system indicators and input isolation.
- Minimal applications, games and GPU clients get native windows automatically.

Disadvantages:

- Conventional SSD wastes vertical space.
- Difficult to integrate tabs, search fields and toolbars into title bars.
- Custom window shapes and layouts require protocol extensions.
- The window server needs text rendering, styling and potentially widget infrastructure.

Qt's [server-side decoration compositor example](https://doc.qt.io/QT-6/qtwaylandcompositor-server-side-decoration-example.html) illustrates this model particularly well.


### **1.2. Client-side decorations (CSD)**

![Files – GNOME 应用](https://images.openai.com/static-rsc-4/PAhQ9LofsKJVVZiedeyddSQtcV4Vn_yRQiDG1GLiozt3D7b9uuGUc54sdxuxyTnH1xrWue2iAIQiFmPZX1hmy27rQeHS0i_woWimSlEp03BYQGNa7URISzVZ5iCDwakzXpmjSRzY33cFcsLQhUuHBEA5Y_1JkKBikpDBD26D7lo?purpose=inline)

GTK — unified header bar

![Firefox GNOME theme: toolbar separator turns white when unfocused · Issue #732 · GradienceTeam/Gradience · GitHub](https://images.openai.com/static-rsc-4/fTWSnyk1xA4EjWabDHsBDYRhwPGY7kKZIb08w1WPSNdqb7mEVAfEOAgNk28S1ABRWh4yMNyDQh9k9qzv9PfyrV6vXAW9wjLb4B59H99WUbM8og6LyN4zMa1qmHNT95xRDYqXjvDllqTzHdtPd_pKesHa0-e57wbNASm3AYR4w48?purpose=inline)

Firefox — tabs replacing the title bar

![](./image/ui-decorations-1-2.svg)

The application or its toolkit draws everything, including the title bar and window controls. The compositor receives the resulting surface.

GNOME's GTK header bars are the canonical example. Wayland provides requests for initiating interactive moves, resizes and window menu operations from client-owned decorations. [The Wayland Protocol](https://wayland-book.com/xdg-shell-in-depth/interactive.html)

Advantages:

- Excellent integration between application UI and window chrome.
- Complete creative freedom.
- Efficient use of screen space.
- Application-specific window shapes.
- No widget toolkit required inside the compositor.

Disadvantages:

- Window controls can become unresponsive with the application.
- Inconsistent appearance across toolkits.
- Every toolkit must implement window-management interactions.
- Focus indicators, accessibility, shadows and resize behavior become fragmented.
- Applications can imitate system chrome.
- The compositor has less semantic information about the window's appearance.
- Even trivial GPU applications may need decoration rendering infrastructure.

I would avoid making this the default for Metta. It optimizes application freedom at the expense of desktop coherence.

### **1.3. Negotiated decorations — the Wayland approach**

Wayland's [xdg-decoration protocol](https://skia.googlesource.com/third_party/sdl/%2B/refs/heads/master/wayland-protocols/xdg-decoration-unstable-v1.xml) lets clients express a preference and compositors select the actual decoration mode.

![](./image/ui-decorations-1-3.svg)

This works reasonably well as an interoperability mechanism, but it does not solve the underlying architectural problem. It chooses between two extremes rather than combining their desirable properties.

Both the compositor and toolkit must potentially implement complete decoration systems. Furthermore, negotiation is optional, which complicates interoperability.

For a greenfield OS, I wouldn't reproduce this binary distinction as the primary model.

### **1.4. System toolkit decorations — the macOS approach**

![How to customize the Finder's toolbar](https://images.openai.com/static-rsc-4/E3YpOQMkZ-KF51UzG5-TCSYkr3t35__zgykrIYbLkTxaxPshvZgfuiiYnNhoGiNuxRkazQ8ObkGZB00NPVeoeqmPXpiJD4QcBC5rEpCQk3TweKUYi8vRGwOXoDiyltbJBBB3GrB4il57V7dP2vR3Wq7jsYVWkfLf29q0YxZXpcU?purpose=inline)

![How to switch to compact tabs on Safari | Laptop Mag](https://images.openai.com/static-rsc-4/ytYtiSdNpH2rG8VOMCMw9wzNrZPhdznR-qVNOO78ChToJ2q2c0CbaO38jpn0_Ix2jly_0mEWQAWKcy57StgT-6zz_XHOPk3Y3OeOcfNJVQIz92cDfSIW6cClZeuIA_P5ulhUx0K4kWiPi7jcnHW3XWNK3ZegPVKFYqFLV2p2HEc?purpose=inline)

![Chapter 2: Hello World | iOS Tutorial Book |  Softcover.io](https://images.openai.com/static-rsc-4/Q6q2h-CRbpzJz0OCY5ThB3TWKY_7bdxmI698WnAfUyx2fPK8m7n9oTTJZdHoa6na8YVEK2diTrrcO_aUhaO4XlDwnSVIyRnualKr7m2Xz2bxMUnu_R_A5qx4zhf8yyRPPHc_7uaPmUFU6IeydKazWFQIUPmJV_vTT9JCbYEMaL4?purpose=inline)

macOS is often described as using system decorations, but architecturally it is more nuanced.

AppKit runs in the application process. `NSWindow` provides standard window chrome, while WindowServer manages the desktop, composition and presentation.

AppKit provides APIs such as:

- `NSWindow.StyleMask.fullSizeContentView`
- `titlebarAppearsTransparent`
- `NSToolbar`
- `NSTitlebarAccessoryViewController`
- `NSWindow.standardWindowButton(_:)`

These allow applications to integrate content with the title bar while retaining native system controls.

The result is a reasonably coherent desktop despite extensive customization.

The key insight is that **system-provided does not necessarily mean server-rendered**.

The downside for Metta is that reproducing AppKit's approach would make native window behavior heavily dependent on the client toolkit. I would prefer a more toolkit-independent foundation.

### **1.5. Windows — customizable non-client areas**

![What's New in Windows 11 2022 Update (22H2)](https://images.openai.com/static-rsc-4/ltbMJZkgPNErGCir_i7p-irFbwv-DEEXxBU6zw_JKu4oYNW4YCX2oDf-9cQCCHpzUpuwIzFCGpL3HAHW5kuv0Mw2arsKrMEQ_jaCYpriH3svqGwXTCaxXBZ09t74nb5U-uCU7oQaKzqZzCNrrkvNu2ZxTNjU4T6JlGwiICY4cTU?purpose=inline)

![Notepad-Tabs: Windows-Editor mit Registerkarten im Gepäck - COMPUTER BILD](https://images.openai.com/static-rsc-4/ehU0D_hLLwFtsHy1EFwJBQ6hJ8JfNHxv5r6KtOUSf7vj9W8grUvWnQnzOz_byfDKyWOjR954d7AHy-66jOX1dLdNq1_2PizhrijljvI7rb4mH4hpeAI4G2CaTFVPCdyPQI-F_tYhLRLxzE7QlEsKD2COfe0DWF1pWeyHutFPCDU?purpose=inline)

![ContentDialog Window using WinUI 3 - C#](https://images.openai.com/static-rsc-4/isCpXcZK-yMsOjBul38WXS2EuIbQwVIFNVeoSqAYCgykc9bYG8ELHfYHhlCnSrofwGrl3m8osoLBmaRZ0bbQpSL7TwEO7nBMppoyFmjJM_wYAfh92xLgitGbUb55tK5dLgIN8f2pMZ9yAB_Km9XIZZZcIBZXmnN58V-l0jCur9o?purpose=inline)

Windows has a particularly interesting distinction between client and non-client areas.

Traditional Win32 applications delegate window frames to the system. More sophisticated applications can extend their content into the frame and customize hit testing.

Relevant APIs include:

| API                            | Purpose                            |
| ------------------------------ | ---------------------------------- |
| `WM_NCCALCSIZE`                | Calculate client area geometry     |
| `WM_NCHITTEST`                 | Classify pointer interaction       |
| `DwmExtendFrameIntoClientArea` | Extend the system frame            |
| `DwmDefWindowProc`             | Delegate standard DWM handling     |
| `AppWindowTitleBar`            | Modern title bar customization     |
| `InputNonClientPointerSource`  | Configure non-client input regions |

Windows demonstrates that visual ownership and input ownership can be separated.

However, its APIs also demonstrate how complicated things become when customization is retrofitted onto an older windowing model.

For Metta, I would borrow the concepts, not the API structure.

## **2. Comparing the architectures**

| Property                     | SSD       | CSD       | System toolkit | Proposed Metta |
| ---------------------------- | --------- | --------- | -------------- | -------------- |
| Desktop consistency          | Excellent | Variable  | Good           | Excellent      |
| Hung-client responsiveness   | Excellent | Poor      | Partial        | Excellent      |
| Integrated toolbars          | Poor      | Excellent | Excellent      | Excellent      |
| Toolkit independence         | Excellent | Poor      | Poor           | Excellent      |
| Trusted chrome               | Excellent | Poor      | Partial        | Excellent      |
| Centralized hit testing      | Excellent | Poor      | Partial        | Excellent      |
| Client customization         | Limited   | Excellent | Excellent      | High           |
| Server complexity            | Medium    | Low       | Medium         | Medium–high    |
| Independent chrome animation | Easy      | Difficult | Possible       | Easy           |

The proposed Metta architecture has a higher initial implementation cost, but it avoids forcing every future application into one of two incompatible decoration models.

## **3. What I would design for Metta**

**Compositor-owned window chrome with client-provided composition slots.**

Instead of treating the decoration as a bitmap surrounding another bitmap, treat the entire window as a retained composition subtree.

![](./image/ui-decorations-3.svg)

The compositor owns the window frame, but applications can embed independently rendered surfaces inside designated areas.

The title bar stops being a special widget and becomes a **system-managed composition container**.

An application can supply tabs, breadcrumbs, search controls, document titles, navigation buttons or even a completely custom header surface.

Meanwhile, the system retains control over window management, clipping, focus, resize regions and standard controls.

### **3.1. The window composition tree**

This fits naturally into our previous three-tree architecture for Syna.

|**Desktop composition tree**||
|--|--|
|  **Window**                         | System |
|  --Shadow                           | System |
|  --Frame / clipping geometry        | System |
|  --**Header container**             | System |
|  ----Application identity           | System |
|  ----Title / drag region            | System |
|  ----Header accessory surface       | Client |
|  ----Window controls                | System |
|  --**Content surface**              | Client |
|  --Resize hit regions               | System |

The client doesn't need access to the actual desktop composition tree. It only receives capabilities to the surfaces it is authorized to render into.

The entire window subtree can then be moved, scaled, faded, clipped or animated independently of the client.

This is essentially the same principle we discussed when looking at Core Animation and Fuchsia Flatland.

### **3.2. Provide several window styles**

I would define a small number of semantic decoration styles rather than expose arbitrary decoration flags.

![](./image/ui-decorations-3-2-a.svg)

**Standard**

Ordinary applications and dialogs

![](./image/ui-decorations-3-2-b.svg)

**Unified**

Browsers, editors and file managers

![](./image/ui-decorations-3-2-c.svg)

**Overlay**

Media applications and visually rich content

![](./image/ui-decorations-3-2-d.svg)

**Borderless**

Games, fullscreen and specialized windows

![](./image/ui-decorations-3-2-e.svg)

**Compact**

Floating tool palettes and inspectors

I would also keep window **role** separate from decoration style. A modal dialog, popup, floating palette and ordinary top-level window have different behavioral semantics regardless of how their chrome looks.

For example, fullscreen is a window state, not a decoration style.

### **3.3. Surface slots**

Rather than invent a protocol for every possible toolbar widget, provide generic surface slots.

```rust
enum ChromeSlot {
    Leading,
    Center,
    Trailing,
    Header,
    Footer,
}
```

The application requests a slot and receives a surface capability together with layout constraints.

Conceptually:

```rust
let window = desktop.create_window(WindowSpec {
    title: "Syna Editor".into(),
    role: WindowRole::Normal,
    chrome: ChromeStyle::Unified,
    ..Default::default()
})?;

let content = window.content_surface()?;

let tabs = window.create_accessory(
    ChromeSlot::Header,
    AccessoryConstraints {
        min_width: 120.0,
        preferred_width: 480.0,
        stretch: true,
    },
)?;
```

The application can render into `content` and `tabs` using Syna, a different GUI toolkit, software rendering or a GPU API.

The compositor doesn't need to know what a tab widget is.

It only needs to know:

- Surface dimensions and layout constraints.
- Composition order and clipping.
- Input and drag regions.
- Presentation synchronization.
- The relationship between the accessory and its parent window.

This is much more extensible than adding dedicated APIs for tabs, search bars, toolbars and so on.

The Rust interface above is illustrative, not an existing Metta API.

## **4. The difficult part: input ownership**

Drawing decorations is actually the easy part. Deciding who receives input is the more interesting problem.

Consider a browser tab bar.

![](./image/ui-decorations-4.svg)

The application should be able to describe semantic input regions to the compositor.

```rust
enum HitRegionKind {
    Client,
    WindowDrag,
    WindowMenu,
    Passthrough,
}
```

System-owned resize regions and standard window controls would be managed separately and would take priority.

I would avoid synchronous client callbacks equivalent to `WM_NCHITTEST`. Instead, the client publishes retained hit regions alongside its surface presentation.

That gives us:

- No IPC round trip for every pointer movement.
- No dependency on client responsiveness.
- Predictable input routing.
- Atomic updates to visual content and hit regions.
- Compositor-side cursor selection.
- Correct interaction during compositor animations.

The regions must be clipped to the client's authorized surface bounds. They must never grant the application authority over other windows or system-owned controls.

## **5. Where should the decorator actually run?**

There are three plausible implementations.

![](./image/ui-decorations-5-a.svg)

**A. Inside the compositor**

Haiku-like approach

The compositor contains the decoration layout and rendering code.

Simple and fast, but increases the compositor's complexity and failure domain.

![](./image/ui-decorations-5-b.svg)

**B. Separate decoration service**

Microkernel-friendly approach

A desktop shell or decoration service produces chrome scenes for the compositor.

Better isolation, replaceability and independent development, at the cost of synchronization and IPC.

![](./image/ui-decorations-5-c.svg)

**C. Shared client library**

AppKit-like approach

Every application links a standard decoration implementation.

Easy toolkit integration, but brings back client dependency and duplicated state.

For Metta, **I would target B architecturally, but implement A initially.**

Define a decorator interface from the beginning so it can later become a separate userspace service. Don't introduce cross-process complexity until there is a concrete benefit.

Importantly, I would not use dynamically loaded native decorator plugins inside the compositor as the final extensibility mechanism. A capability-based OS provides a much better isolation mechanism than traditional in-process plugins.

## **6. Integration with Syna**

One particularly attractive possibility is to implement the system decorator itself using Syna.

However, I would avoid making the compositor depend on the complete Syna application framework.

![](./image/ui-decorations-6.svg)

This gives us a clean separation of responsibilities:

| Component     | Responsibility                                    |
| ------------- | ------------------------------------------------- |
| Syna UI       | Widget layout, properties, styles and interaction |
| Syna renderer | Rendering retained UI scenes                      |
| Decorator     | Chrome layout, theme and standard controls        |
| Desktop shell | Window management policy                          |
| Compositor    | Scene composition, input routing and presentation |
| Vesper        | Capabilities, isolation and underlying resources  |

The compositor may consume rendered chrome surfaces or a restricted retained scene representation. It should not need to understand Syna widgets, ECS components, application properties or layout algorithms.

This also makes it possible to have alternative desktop environments without requiring alternative application builds.

## **7. Geometry and synchronization**

I would explicitly distinguish four geometries for every window.

![](./image/ui-decorations-7.svg)

`Content bounds` describe the application layout area. `Frame bounds` describe the actual managed window. `Input bounds` can extend beyond the frame for invisible resize handles. `Visual bounds` include shadows and other effects.

These should not be conflated into one rectangle.

For resizing and theme changes, the compositor sends an atomic configuration containing the new geometry, scale, window state and accessory slot allocations.

```rust
struct WindowConfiguration {
    serial: u64,
    content_size: LogicalSize,
    frame_insets: Insets,
    scale: ScaleFactor,
    state: WindowState,
    accessories: Vec<AccessoryAllocation>,
}
```

The client acknowledges the configuration when presenting the corresponding content.

During interactive resize, the compositor can immediately update the frame and temporarily clip or scale the previous content until a matching presentation arrives.

This avoids the familiar problem of title bars, borders and content visibly lagging behind one another.

## **8. Handling an unresponsive application**

This is one of the strongest arguments for the hybrid model.

**Window responsiveness demonstration**

Client hung

Syna Editor

Document tabs

Application running normally

Move window

Resize window

Minimize

Request close

Switch application tabs

Edit document

Illustrative behavior: system-owned chrome remains functional even when client surfaces stop updating.

The desktop must always retain an out-of-band mechanism to move, minimize, close or terminate an unresponsive window, including borderless windows.

A close request and forced process termination should be distinct operations.

For a capability-oriented OS, I would also distinguish the window management capability from the rendering capability. Having permission to submit pixels should not automatically grant permission to manipulate the desktop.

## **9. Theme and decorator extensibility**

Given the BeOS-inspired visual identity we have been exploring for Metta, I would make decorators a first-class desktop customization mechanism.

![Operating System Screenshot: beinc beos 05](https://images.openai.com/static-rsc-4/i3DfWwDoloFaEP1ba4yuvJWEARZtqzL7UB5lUcsvBihzdjHb_K8SDHok3Nn52DB2NyDWQnBLT0sVSZzFU4_g0cPdN77mbqP9lRvhxUTCdLZxdpplHbMXlFdZq42pW2nrXulM6pAS4wyn_W3_XxsaUxywXBI09iJlImikXxvtRms?purpose=inline)

![Haiku Stack & Tile API - what about applications stacking themselves? - Ideas - Haiku Community](https://images.openai.com/static-rsc-4/aN8FA902gAkgmWS6zwo2NgNvgQja67CCSvYl_mfWlg-hym5c5jSlB06pnSQgKFtJIixmmPT2Od9UY00PhXGas6logXOHwO_5NLJWEnRzHu0QObm33FFnRqb2XHwZbPbh1D7Uqulr8glKD2zivdPRpS5FZ3hTOlTN5Doivo7XCAA?purpose=inline)

![AmigaOne, el ordenador con espíritu “Amiga” y corazón PowerPC que intentó mantener viva a una leyenda](https://images.openai.com/static-rsc-4/Ij9eYsICu26xcaeLKWkC1hE-Urq7kn_cUL2Ft7wHGVAuHtvNQu5NIxb3Kb5i4cqI784X5OxXHIK-Dvm0_5_jXaAZDzZ5asSi3TSW4jYPNwOO6V1kKKgiyt5qzZt4WtHeUoYLc3PZpPs2x4zCCihi7l8hK9EUZZgUEtCfu21IIII?purpose=inline)

![SerenityOS is a Graphical Unix-like Operating System for x86-64 Computers](https://images.openai.com/static-rsc-4/GAdXXbxy5zjfgIixt11XjrN4zVC07jezbOVa-KCf_Sv7X96CR_VIVrODg6xL-QUIrKHa03-WjgL2kwSQ6jIIPVtr1Cp8W4SqhdDJ-K5kpmhPvnbSqemTQqycIU6WHeeyPlvqC_TdD-ECR2FGHZ8cCyzaYTLndYjnxioP40g2jjo?purpose=inline)

14

Haiku's Stack & Tile feature is especially worth studying. It demonstrates that decorations can become an actual window-management interface rather than merely ornamental borders.

A future Metta decorator could implement:

- Haiku-style partial-width title tabs.
- System-managed groups of tabbed windows.
- Tiling-aware borders.
- Compact tool windows.
- Touch-oriented window controls.
- Accessibility-oriented large decorations.
- Different decoration styles for different workspaces.

Notice that system-managed window tabs are fundamentally different from application-managed document tabs. Both can coexist in the proposed architecture.

I would separate three levels of customization:

| Level        | Changes                                              |
| ------------ | ---------------------------------------------------- |
| Theme        | Colors, fonts, spacing, radii, icons                 |
| Decorator    | Chrome layout, visual structure, interaction regions |
| Shell policy | Tiling, stacking, snapping, grouping and placement   |

Changing the theme should not require replacing the decorator. Changing the decorator should not require replacing the window manager.

## **10. Implementation roadmap**

I wouldn't implement the entire architecture immediately.

1. **Basic server-side decorations**

   Standard frame, title, controls, resizing, focus state and shadows. One application content surface. Establish the geometry and window lifecycle protocol.
2. **Retained decoration scenes**

   Independent chrome composition nodes, compositor animations, theme metrics and a replaceable decorator interface.
3. **Client accessory surfaces**

   Header slots, layout negotiation, retained input regions and synchronized presentation.
4. **External decorator service**

   Move chrome generation outside the compositor, potentially using Syna. Provide a minimal built-in fallback if the service fails.
5. **Advanced window management**

   System-managed tab groups, Haiku-like stacking, tiling-aware decorations, custom shell policies and accessibility integration.

The first stage is essentially a conventional window server. The later stages introduce the architectural advantages without requiring a redesign of the application-facing window protocol.

## **11. Source code worth studying**

These are the implementations I would prioritize for Metta, rather than studying every existing GUI framework equally.

| Project                                                                                                              | What to investigate                                                       |
| -------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| [Haiku](https://github.com/haiku/haiku)                                                       | `src/servers/app/decorator/`, Stack & Tile, decorator abstraction         |
| [KWin](https://invent.kde.org/plasma/kwin)                                                    | Decoration integration, input routing, window geometry                    |
| [KDecoration](https://invent.kde.org/plasma/kdecoration)                                      | Separation of decorator implementation and window manager                 |
| [Fuchsia](https://fuchsia.dev/)                                                               | Flatland, cross-process composition and presentation                      |
| [SerenityOS](https://github.com/SerenityOS/serenity)                                          | WindowServer, `WindowFrame`, straightforward SSD implementation           |
| [skiftOS](https://github.com/skift-org/skift)                                                 | Modern UI design and reusable rendering infrastructure                    |
| [Essence](https://github.com/nakst/essence)                                                   | Integrated desktop UI and original windowing design                       |
| [Wayland protocols](https://gitlab.freedesktop.org/wayland/wayland-protocols)                 | Configure/acknowledge lifecycle, surface roles and decoration negotiation |
| [Apple AppKit](https://developer.apple.com/documentation/appkit/nswindow)                     | Title bar accessories and unified toolbars                                |
| [Windows AppWindowTitleBar](https://learn.microsoft.com/en-us/windows/apps/develop/title-bar) | Custom chrome and non-client input regions                                |

I would start with **Haiku, KDecoration and Flatland**. Together, they cover replaceable decoration implementations, window manager integration and modern cross-process composition.

## **12. Final recommendation**

For Metta, I would establish the following design principles:

- **Windows are system-owned objects, not application-owned bitmaps.**
- Decorations are retained composition subtrees.
- Standard decorations are provided automatically.
- Applications can embed independently rendered accessory surfaces.
- Window management and rendering capabilities are separate.
- The compositor owns authoritative hit testing and window state.
- The decorator is replaceable and eventually process-isolated.
- Fully custom and borderless windows remain supported.
- Shadows, clipping, focus indicators and window animations are compositor responsibilities.
- The windowing protocol is independent of Syna.

The result would combine the desktop coherence of BeOS/Haiku, the integrated chrome of macOS, the surface model of Wayland, and the retained cross-process composition architecture of Flatland.

Most importantly, **Metta wouldn't need to choose between SSD and CSD.** It would treat decoration as a composition and ownership problem, which is a more useful abstraction for a modern capability-based operating system.
