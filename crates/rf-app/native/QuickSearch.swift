import AppKit
import Combine
import SwiftUI
import Quartz

private final class FilePreview: NSResponder, QLPreviewPanelDataSource {
    var item: NSURL?

    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool { item != nil }
    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) { panel.dataSource = self }
    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) { panel.dataSource = nil }
    func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int { item == nil ? 0 : 1 }
    func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> QLPreviewItem! { item }
}

@_cdecl("ifinder_toggle_preview")
public func toggleFilePreview(_ path: UnsafePointer<CChar>) {
    let url = NSURL(fileURLWithFileSystemRepresentation: path, isDirectory: false, relativeTo: nil)
    DispatchQueue.main.async {
        guard let panel = QLPreviewPanel.shared() else { return }
        if panel.isVisible {
            panel.orderOut(nil)
            return
        }
        guard let owner = NSApp.keyWindow ?? NSApp.mainWindow else { return }
        let controller: FilePreview
        if let existing = owner.nextResponder as? FilePreview {
            controller = existing
        } else {
            controller = FilePreview()
            controller.nextResponder = owner.nextResponder
            owner.nextResponder = controller
            objc_setAssociatedObject(owner, &previewKey, controller, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        }
        controller.item = url
        panel.updateController()
        panel.reloadData()
        panel.makeKeyAndOrderFront(nil)
    }
}

private var previewKey: UInt8 = 0

private let fieldHeight: CGFloat = 64
private let shadowMargin: CGFloat = 26
private typealias SearchEvent = @convention(c) (Int32, UInt64, UnsafePointer<CChar>?, Int32) -> Void

private struct Hit: Decodable, Identifiable {
    let id: Int
    let name: String
    let detail: String
    let directory: Bool
    let icon: [UInt8]?

    var image: NSImage {
        guard let icon, icon.count == 64 * 64 * 4,
              let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 64, pixelsHigh: 64,
                  bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                  colorSpaceName: .deviceRGB, bitmapFormat: [.alphaNonpremultiplied],
                  bytesPerRow: 256, bitsPerPixel: 32), let pixels = rep.bitmapData else {
            return NSWorkspace.shared.icon(for: directory ? .folder : .data)
        }
        // The shared Fluent renderer returns straight-alpha BGRA.
        for i in stride(from: 0, to: icon.count, by: 4) {
            pixels[i] = icon[i + 2]; pixels[i + 1] = icon[i + 1]
            pixels[i + 2] = icon[i]; pixels[i + 3] = icon[i + 3]
        }
        let image = NSImage(size: NSSize(width: 32, height: 32))
        image.addRepresentation(rep)
        return image
    }
}

private final class SearchPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { true }
}

private final class SearchController: NSObject, ObservableObject, NSWindowDelegate, NSTextFieldDelegate {
    @Published var hits: [Hit] = []
    @Published var selected = 0
    @Published var status = ""
    @Published var expanded = false
    @Published var height = fieldHeight

    let panel = SearchPanel(contentRect: .zero, styleMask: [.borderless],
                            backing: .buffered, defer: false)
    let field = NSTextField()
    private var event: SearchEvent?
    private var revision: UInt64 = 0
    private var hiding = false
    private var pendingPresentation = false

    override init() {
        super.init()
        field.font = .systemFont(ofSize: 17)
        field.placeholderString = "搜索文件与文件夹"
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.cell?.sendsActionOnEndEditing = false
        field.maximumNumberOfLines = 1
        field.delegate = self
        field.setAccessibilityLabel("搜索文件与文件夹")

        panel.delegate = self
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.isFloatingPanel = true
        panel.becomesKeyOnlyIfNeeded = false
        panel.hidesOnDeactivate = false
        panel.isMovableByWindowBackground = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        let host = NSHostingView(rootView: SearchSurface(controller: self))
        host.sizingOptions = []
        panel.contentView = host
        panel.initialFirstResponder = field
        NotificationCenter.default.addObserver(self, selector: #selector(presentIfPending),
                                               name: NSApplication.didBecomeActiveNotification, object: NSApp)
    }

    var visible: Bool { panel.isVisible }
    var presented: Bool { visible || pendingPresentation }

    func show(_ callback: @escaping SearchEvent) {
        event = callback
        pendingPresentation = true
        if NSApp.isActive {
            presentIfPending()
        } else {
            // A regular panel cannot take the key window while iFinder is in
            // the background. Wait for activation before focusing the field.
            NSApp.activate(ignoringOtherApps: true)
            if NSApp.isActive { presentIfPending() }
        }
    }

    @objc private func presentIfPending() {
        guard pendingPresentation else { return }
        pendingPresentation = false
        let point = NSEvent.mouseLocation
        guard let screen = NSScreen.screens.first(where: { $0.frame.contains(point) }) ?? NSScreen.main else { return }
        let area = screen.visibleFrame
        let width = min(720, area.width - shadowMargin * 2)
        let size = NSSize(width: width + shadowMargin * 2, height: fieldHeight + shadowMargin * 2)
        panel.setFrame(NSRect(x: area.midX - size.width / 2,
                              y: area.maxY - area.height * 0.18 - size.height,
                              width: size.width, height: size.height), display: true)
        panel.makeKeyAndOrderFront(nil)
        panel.makeFirstResponder(field)
        DispatchQueue.main.async { [weak self] in
            guard let self, self.visible, self.panel.isKeyWindow,
                  self.field.currentEditor() == nil else { return }
            self.panel.makeFirstResponder(self.field)
        }
    }

    func hide() {
        pendingPresentation = false
        guard visible, !hiding else { return }
        hiding = true
        defer { hiding = false }
        event?(2, revision, nil, 0)
        panel.orderOut(nil)
        panel.makeFirstResponder(nil)
        field.stringValue = ""
        hits = []
        selected = 0
        status = ""
        expanded = false
        height = fieldHeight
    }

    func windowDidResignKey(_ notification: Notification) { hide() }

    func controlTextDidChange(_ notification: Notification) {
        revision &+= 1
        let query = field.stringValue
        hits = []
        selected = 0
        expanded = !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        status = expanded ? "正在搜索…" : ""
        resize()
        query.withCString { event?(0, revision, $0, 0) }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy command: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        switch command {
        case #selector(NSResponder.cancelOperation(_:)):
            hide()
        case #selector(NSResponder.moveUp(_:)):
            selected = max(0, selected - 1)
        case #selector(NSResponder.moveDown(_:)):
            selected = min(max(0, hits.count - 1), selected + 1)
        case #selector(NSResponder.insertNewline(_:)):
            accept(selected, directly: NSApp.currentEvent?.modifierFlags.contains(.command) == true)
        default:
            return false
        }
        return true
    }

    func accept(_ row: Int, directly: Bool = false) {
        guard hits.indices.contains(row) else { return }
        event?(1, revision, nil, Int32(row) | (directly ? 1 << 30 : 0))
        hide()
    }

    func update(_ requestedRevision: UInt64, data: String, status: String) {
        guard visible, expanded, revision == requestedRevision,
              let decoded = try? JSONDecoder().decode([Hit].self, from: Data(data.utf8)) else { return }
        hits = decoded
        selected = min(selected, max(0, hits.count - 1))
        self.status = status
        resize()
    }

    private func resize() {
        let frame = panel.frame
        let area = (panel.screen ?? NSScreen.main)?.visibleFrame ?? frame
        let maximum = min(540, max(164, frame.maxY - area.minY - shadowMargin * 2))
        let next = expanded ? min(maximum, fieldHeight + CGFloat(max(2, min(hits.count, 7))) * 56 + 34) : fieldHeight
        guard next != height else { return }
        let target = NSRect(x: frame.minX, y: frame.maxY - next - shadowMargin * 2,
                            width: frame.width, height: next + shadowMargin * 2)
        if target.height > frame.height { panel.setFrame(target, display: true) }
        withAnimation(.easeInOut(duration: 0.18)) { height = next }
        if target.height < frame.height {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.19) { [weak self] in
                guard let self, self.visible, self.height == next else { return }
                var current = self.panel.frame
                current.origin.y = current.maxY - target.height
                current.size.height = target.height
                self.panel.setFrame(current, display: true)
            }
        }
    }
}

private struct SearchField: NSViewRepresentable {
    let field: NSTextField
    func makeNSView(context: Context) -> NSTextField { field }
    func updateNSView(_ view: NSTextField, context: Context) {}
}

private struct SearchSurface: View {
    @ObservedObject var controller: SearchController
    private let outline = RoundedRectangle(cornerRadius: fieldHeight / 2, style: .continuous)

    var body: some View {
        GeometryReader { geometry in
            VStack(spacing: 0) {
                HStack(spacing: 10) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 19))
                        .foregroundStyle(.secondary)
                        .frame(width: 22)
                        .accessibilityHidden(true)
                    SearchField(field: controller.field).frame(height: 25)
                    if !controller.field.stringValue.isEmpty && controller.expanded {
                        Button {
                            controller.field.stringValue = ""
                            if let editor = controller.field.currentEditor() { editor.string = "" }
                            controller.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification))
                        } label: {
                            Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("清空搜索")
                    }
                }
                .padding(.horizontal, 20)
                .frame(height: fieldHeight)

                if controller.expanded {
                    Divider()
                    if controller.hits.isEmpty {
                        Text(controller.status)
                            .foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    } else {
                        ScrollViewReader { proxy in
                            ScrollView {
                                LazyVStack(spacing: 0) {
                                    ForEach(controller.hits) { hit in
                                        Button {
                                            controller.accept(hit.id)
                                        } label: {
                                            HStack(spacing: 12) {
                                                Image(nsImage: hit.image)
                                                    .resizable()
                                                    .scaledToFit()
                                                    .frame(width: 32, height: 32)
                                                VStack(alignment: .leading, spacing: 3) {
                                                    Text(hit.name).lineLimit(1)
                                                    Text(hit.detail)
                                                        .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                                }
                                                Spacer(minLength: 0)
                                            }
                                            .padding(.horizontal, 12)
                                            .frame(height: 56)
                                            .background(controller.selected == hit.id ? Color.accentColor.opacity(0.22) : .clear,
                                                        in: RoundedRectangle(cornerRadius: 10))
                                            .contentShape(Rectangle())
                                        }
                                        .buttonStyle(.plain)
                                        .id(hit.id)
                                    }
                                }
                                .padding(.horizontal, 10)
                            }
                            .onReceive(controller.$selected.removeDuplicates()) { index in
                                proxy.scrollTo(index)
                            }
                        }
                    }
                    Text(controller.status)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .frame(height: 32)
                        .opacity(controller.hits.isEmpty ? 0 : 1)
                }
            }
            .frame(width: geometry.size.width - shadowMargin * 2, height: controller.height, alignment: .top)
            .background {
                if #available(macOS 27.2, *) {
                    Color.clear.glassEffect(.regular.interactive(), in: outline)
                } else {
                    outline.fill(.regularMaterial)
                }
            }
            .clipShape(outline)
            .shadow(color: .black.opacity(0.16), radius: 8, y: 3)
            .padding(shadowMargin)
        }
    }
}

// All entry points are called by the application's main-thread GPUI event loop.
private var controller: SearchController?

@_cdecl("ifinder_search_toggle")
func toggleSearch(_ event: @escaping @convention(c) (Int32, UInt64, UnsafePointer<CChar>?, Int32) -> Void) {
    if controller == nil { controller = SearchController() }
    guard let controller else { return }
    if controller.presented { controller.hide() } else { controller.show(event) }
}

@_cdecl("ifinder_search_hide")
func hideSearch() { controller?.hide() }

@_cdecl("ifinder_search_update")
func updateSearch(_ revision: UInt64, _ data: UnsafePointer<CChar>, _ status: UnsafePointer<CChar>) {
    controller?.update(revision, data: String(cString: data), status: String(cString: status))
}


@available(macOS 27.2, *)
private final class ConcentricGlassView: NSGlassEffectView {
    enum CornerMode: Equatable {
        case fixed(CGFloat)
        case concentric
        case capsule
    }

    var cornerMode: CornerMode = .fixed(8) {
        didSet {
            guard cornerMode != oldValue else { return }
            invalidateCornerConfiguration()
            syncContentLayerCorner()
        }
    }

    override var cornerConfiguration: NSViewCornerConfiguration? {
        switch cornerMode {
        case .fixed(let radius):
            return .uniformCorners(radius: .fixed(radius))
        case .concentric:
            return .uniformCorners(radius: .containerConcentric)
        case .capsule:
            return .capsule
        }
    }

    override func viewDidChangeEffectiveCornerRadii() {
        super.viewDidChangeEffectiveCornerRadii()
        syncContentLayerCorner()
    }

    override func layout() {
        super.layout()
        syncContentLayerCorner()
    }

    func syncContentLayerCorner() {
        guard let content = contentView else { return }
        if content.layer?.backgroundColor != nil {
            content.wantsLayer = true
            content.layer?.masksToBounds = true
            content.layer?.cornerCurve = .continuous
            let resolved: CGFloat
            if let radii = effectiveCornerRadii {
                resolved = radii.topLeft
            } else {
                switch cornerMode {
                case .fixed(let r): resolved = min(r, bounds.width / 2, bounds.height / 2)
                case .capsule: resolved = min(bounds.width, bounds.height) / 2
                case .concentric: resolved = 8
                }
            }
            if content.layer?.cornerRadius != resolved {
                content.layer?.cornerRadius = resolved
            }
        } else if content.layer?.masksToBounds == true {
            content.layer?.masksToBounds = false
            content.layer?.cornerRadius = 0
        }
    }
}

@available(macOS 27.2, *)
private final class WorkspaceGlass: NSView {
    var menuOpenCount = 0
    var keepsActiveAppearance: Bool {
        window?.isKeyWindow == true || (menuOpenCount > 0 && NSApp.isActive)
    }
    let backdrop = NSVisualEffectView()
    let effects = NSGlassEffectContainerView()
    let surfaces = NSView()
    let cardEffects = NSGlassEffectContainerView()
    let cardSurfaces = NSView()
    var panels: [UInt32: ConcentricGlassView] = [:]
    var visible: Set<UInt32> = []

    override init(frame: NSRect) {
        super.init(frame: frame)
        autoresizingMask = [.width, .height]
        wantsLayer = true
        backdrop.frame = bounds
        backdrop.autoresizingMask = [.width, .height]
        backdrop.material = .popover
        backdrop.blendingMode = .behindWindow
        backdrop.state = .active
        addSubview(backdrop)
        effects.frame = bounds
        effects.autoresizingMask = [.width, .height]
        effects.contentView = surfaces
        addSubview(effects)
        cardEffects.frame = bounds
        cardEffects.autoresizingMask = [.width, .height]
        cardEffects.contentView = cardSurfaces
        addSubview(cardEffects, positioned: .above, relativeTo: effects)
    }

    required init?(coder: NSCoder) { nil }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        let center = NotificationCenter.default
        center.removeObserver(self)
        let workspaceCenter = NSWorkspace.shared.notificationCenter
        workspaceCenter.removeObserver(self)
        if let window {
            center.addObserver(self, selector: #selector(displayStateChanged(_:)),
                               name: NSWindow.didBecomeKeyNotification, object: window)
            center.addObserver(self, selector: #selector(displayStateChanged(_:)),
                               name: NSWindow.didResignKeyNotification, object: window)
            center.addObserver(self, selector: #selector(displayStateChanged(_:)),
                               name: NSApplication.didResignActiveNotification, object: NSApp)
            center.addObserver(self, selector: #selector(displayStateChanged(_:)),
                               name: NSApplication.didBecomeActiveNotification, object: NSApp)
            workspaceCenter.addObserver(self, selector: #selector(displayStateChanged(_:)),
                                        name: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification, object: nil)
        }
        updateBackdrop()
    }

    @objc private func displayStateChanged(_ notification: Notification) {
        updateBackdrop()
    }

    func updateBackdrop() {
        let workspace = NSWorkspace.shared
        let blurred = keepsActiveAppearance
            && !workspace.accessibilityDisplayShouldReduceTransparency
            && !workspace.accessibilityDisplayShouldIncreaseContrast
        backdrop.isHidden = !blurred
        backdrop.state = blurred ? .active : .inactive
        let dark = appearance?.name == .darkAqua
        let color = NSColor(white: dark ? (blurred ? 0.145 : 0.11) : (blurred ? 0.88 : 0.94),
                            alpha: blurred ? 0.36 : 1)
        layer?.backgroundColor = color.cgColor
    }

    func finishFrame() {
        for id in Set(panels.keys).subtracting(visible) {
            panels.removeValue(forKey: id)?.removeFromSuperview()
        }
    }
}

@_cdecl("ifinder_glass_available")
func ifinderGlassAvailable() -> UInt8 {
    if #available(macOS 27.2, *) { return 1 }
    return 0
}

@_cdecl("ifinder_glass_attached")
func ifinderGlassAttached(_ ptr: UnsafeMutableRawPointer) -> UInt8 {
    guard #available(macOS 27.2, *) else { return 0 }
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    return view.superview?.subviews.contains { $0 is WorkspaceGlass } == true ? 1 : 0
}

@_cdecl("ifinder_glass_accessibility")
func ifinderGlassAccessibility() -> UInt8 {
    let workspace = NSWorkspace.shared
    let transparency: UInt8 = workspace.accessibilityDisplayShouldReduceTransparency ? 1 : 0
    let contrast: UInt8 = workspace.accessibilityDisplayShouldIncreaseContrast ? 2 : 0
    return transparency | contrast
}

@_cdecl("ifinder_glass_begin")
func ifinderGlassBegin(_ ptr: UnsafeMutableRawPointer, _ enabled: UInt8, _ dark: UInt8) {
    guard #available(macOS 27.2, *) else { return }
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    guard let parent = view.superview else { return }
    let existing = parent.subviews.first { $0 is WorkspaceGlass } as? WorkspaceGlass
    guard enabled != 0 else {
        existing?.removeFromSuperview()
        return
    }
    let glass = existing ?? WorkspaceGlass(frame: view.frame)
    if existing == nil { parent.addSubview(glass, positioned: .below, relativeTo: view) }
    let appearance: NSAppearance.Name = dark != 0 ? .darkAqua : .aqua
    if glass.appearance?.name != appearance {
        glass.appearance = NSAppearance(named: appearance)
        glass.updateBackdrop()
    }
    glass.visible.removeAll(keepingCapacity: true)
    DispatchQueue.main.async { [weak glass] in glass?.finishFrame() }
}

@_cdecl("ifinder_glass_window_corner")
func ifinderGlassWindowCorner(_ ptr: UnsafeMutableRawPointer, _ fallback: Double) -> Double {
    guard #available(macOS 27.2, *) else { return fallback }
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    if let glass = view.superview?.subviews.first(where: { $0 is WorkspaceGlass }) as? WorkspaceGlass {
        for id: UInt32 in [9, 1] {
            if let panel = glass.panels[id],
               panel.cornerMode == .concentric,
               let radii = panel.effectiveCornerRadii {
                return Double(radii.topLeft)
            }
        }
    }
    if let radii = view.window?.contentView?.effectiveCornerRadii {
        let outer = max(radii.topLeft, radii.topRight, radii.bottomLeft, radii.bottomRight)
        return Double(max(0, outer - 8))
    }
    return fallback
}

@_cdecl("ifinder_glass_surface")
func ifinderGlassSurface(_ ptr: UnsafeMutableRawPointer, _ id: UInt32, _ x: Double, _ y: Double,
                         _ width: Double, _ height: Double, _ radius: Double, _ treatment: UInt8,
                         _ cornerModeRaw: UInt8) {
    guard #available(macOS 27.2, *) else { return }
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    guard let glass = view.superview?.subviews.first(where: { $0 is WorkspaceGlass }) as? WorkspaceGlass else { return }
    let rect = NSRect(x: x, y: glass.bounds.height - y - height, width: width, height: height)
    let mode: ConcentricGlassView.CornerMode
    switch cornerModeRaw {
    case 1:
        mode = .concentric
    case 2:
        mode = .capsule
    default:
        mode = .fixed(min(radius, width / 2, height / 2))
    }
    let panel: ConcentricGlassView
    let isNew: Bool
    if let existing = glass.panels[id] {
        panel = existing
        isNew = false
    } else {
        panel = ConcentricGlassView(frame: rect)
        panel.style = .regular
        panel.contentView = NSView()
        panel.cornerMode = mode
        let container = id & 0x8000_0000 != 0 ? glass.cardSurfaces : glass.surfaces
        container.addSubview(panel)
        glass.panels[id] = panel
        isNew = true
    }
    if panel.cornerMode != mode {
        panel.cornerMode = mode
    }
    if treatment == 1 {
        let tint = NSColor(white: glass.appearance?.name == .darkAqua ? 0.13 : 1, alpha: 0.10)
        if panel.tintColor != tint { panel.tintColor = tint }
        panel.contentView?.layer?.backgroundColor = nil
    } else if treatment == 2 || treatment == 3 {
        let dark = glass.appearance?.name == .darkAqua
        let alpha: CGFloat = treatment == 2 ? 0.88 : 0.62
        let bg = NSColor(white: dark ? 0.11 : 0.97, alpha: alpha).cgColor
        if panel.tintColor != nil { panel.tintColor = nil }
        panel.contentView?.wantsLayer = true
        panel.contentView?.layer?.backgroundColor = bg
    } else {
        if panel.tintColor != nil { panel.tintColor = nil }
        panel.contentView?.layer?.backgroundColor = nil
    }
    let frameChanged = panel.frame != rect
    if frameChanged { panel.frame = rect }
    if isNew || frameChanged {
        panel.layoutSubtreeIfNeeded()
    }
    panel.syncContentLayerCorner()
    glass.visible.insert(id)
}


@_cdecl("ifinder_menu_blur")
func ifinderMenuBlur(_ ptr: UnsafeMutableRawPointer, _ radius: Double, _ dark: UInt8) {
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    guard let parent = view.superview else { return }
    let backdrop = NSVisualEffectView(frame: view.frame)
    backdrop.autoresizingMask = [.width, .height]
    backdrop.appearance = NSAppearance(named: dark == 0 ? .aqua : .darkAqua)
    backdrop.material = .menu
    backdrop.blendingMode = .behindWindow
    backdrop.state = .active
    backdrop.wantsLayer = true
    backdrop.layer?.cornerCurve = .continuous
    backdrop.layer?.cornerRadius = radius
    backdrop.layer?.masksToBounds = true
    parent.addSubview(backdrop, positioned: .below, relativeTo: view)
}


@_cdecl("ifinder_glass_menu_open")
func ifinderGlassMenuOpen(_ ptr: UnsafeMutableRawPointer, _ open: UInt8) {
    guard #available(macOS 27.2, *) else { return }
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    guard let glass = view.superview?.subviews.first(where: { $0 is WorkspaceGlass }) as? WorkspaceGlass else { return }
    if open != 0 {
        glass.menuOpenCount += 1
    } else {
        glass.menuOpenCount = max(0, glass.menuOpenCount - 1)
    }
    glass.updateBackdrop()
}

@_cdecl("ifinder_glass_active_appearance")
func ifinderGlassActiveAppearance(_ ptr: UnsafeMutableRawPointer) -> UInt8 {
    guard #available(macOS 27.2, *) else { return 0 }
    let view = Unmanaged<NSView>.fromOpaque(ptr).takeUnretainedValue()
    let glass = view.superview?.subviews.first(where: { $0 is WorkspaceGlass }) as? WorkspaceGlass
    return glass?.keepsActiveAppearance == true ? 1 : 0
}
