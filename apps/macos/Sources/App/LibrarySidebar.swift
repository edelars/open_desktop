import SwiftUI
import ODLocalization

enum LibrarySidebarSearch {
    static func matches(query: String, values: [String]) -> Bool {
        let needle = normalize(query)
        guard !needle.isEmpty else { return true }
        return values.contains { normalize($0).contains(needle) }
    }

    static func retainedSelection(_ current: String?, availableIDs: [String]) -> String? {
        if let current, availableIDs.contains(current) { return current }
        return availableIDs.first
    }

    private static func normalize(_ value: String) -> String {
        value.trimmingCharacters(in: .whitespacesAndNewlines)
            .folding(options: [.caseInsensitive, .diacriticInsensitive], locale: .current)
    }
}

struct HomeLibraryView: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject var tabs: MachineTabWorkspace
    @AppStorage("library.sidebarVisible") private var sidebarVisible = true
    @AppStorage("library.selectedMachineID") private var savedSelection = ""
    @State private var search = ""
    @State private var filter: HomeMachineFilter = .all
    @State private var diagnosticsExpanded = false
    @FocusState private var focusedMachineID: String?

    private var visibleMachines: [MachineController] {
        model.machines.filter { machine in
            filter.includes(machine) && LibrarySidebarSearch.matches(query: search, values: [
                machine.displayName,
                machine.config.map { MachinePresentation.profileText($0.machineProfile) } ?? "",
                machine.entry.bundleURL.lastPathComponent,
            ])
        }
    }

    var body: some View {
        HStack(spacing: 0) {
            if sidebarVisible { sidebar.frame(width: 282) }
            Rectangle().fill(DesktopStyle.line).frame(width: sidebarVisible ? 1 : 0)
            detail.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(DesktopStyle.background)
        .frame(minWidth: 760, minHeight: 520)
        .onAppear {
            if model.selected == nil {
                model.selection = LibrarySidebarSearch.retainedSelection(savedSelection, availableIDs: model.machines.map(\.id))
            }
        }
        .onChange(of: model.selection) { _, value in savedSelection = value ?? "" }
        .onChange(of: model.machines.map(\.id)) { _, ids in
            model.selection = LibrarySidebarSearch.retainedSelection(model.selection, availableIDs: ids)
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                SmallBrandMark().frame(width: 24, height: 24).accessibilityHidden(true)
                Text("Open Desktop").font(.system(size: 19, weight: .semibold)).foregroundStyle(DesktopStyle.text)
                Spacer(minLength: 0)
            }

            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass").foregroundStyle(DesktopStyle.secondary).accessibilityHidden(true)
                TextField(sidebarText("search", "Search machines"), text: $search)
                    .textFieldStyle(.plain).accessibilityLabel(sidebarText("search", "Search machines"))
                    .accessibilityIdentifier("sidebar-search")
                if !search.isEmpty {
                    Button { search = "" } label: { Image(systemName: "xmark.circle.fill") }
                        .buttonStyle(.plain).accessibilityLabel(sidebarText("clear_search", "Clear search"))
                }
            }
            .padding(.horizontal, 10).padding(.vertical, 7)
            .frame(minHeight: 36)
            .background(DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
            .overlay(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius).stroke(DesktopStyle.line, lineWidth: 1))

            HStack(spacing: 8) {
                Text(filter == .all ? sidebarText("machines", "Virtual Machines") : filter.title)
                    .font(.subheadline.weight(.semibold)).foregroundStyle(DesktopStyle.secondary)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                Menu {
                    ForEach(HomeMachineFilter.allCases) { option in
                        Button {
                            filter = option
                        } label: {
                            if filter == option { Label(option.title, systemImage: "checkmark") }
                            else { Text(option.title) }
                        }
                    }
                } label: {
                    Image(systemName: "line.3.horizontal.decrease")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(filter == .all ? DesktopStyle.secondary : DesktopStyle.bright)
                        .frame(width: 32, height: 32)
                        .background(filter == .all ? DesktopStyle.button : DesktopStyle.selection, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
                }
                .menuStyle(.borderlessButton)
                .help(sidebarText("filter", "Filter by power state · %@", filter.title))
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel(sidebarText("filter_accessibility", "Filter by power state"))
                .accessibilityValue(filter.title)
                .accessibilityIdentifier("sidebar-filter")
            }
            .padding(.top, 4)

            ScrollView {
                LazyVStack(spacing: 5) {
                    ForEach(visibleMachines) { machine in machineRow(machine) }
                    if visibleMachines.isEmpty {
                        VStack(alignment: .leading, spacing: 8) {
                            Text(model.machines.isEmpty ? sidebarText("empty", "Your library is empty") : sidebarText("no_matches", "No matching machines"))
                                .font(.callout.weight(.medium)).foregroundStyle(DesktopStyle.text)
                            if model.machines.isEmpty {
                                Text(sidebarText("empty_hint", "Create a machine or open an existing .odvm bundle."))
                                    .font(.caption).foregroundStyle(DesktopStyle.secondary)
                                Button { model.presentOpenPanel() } label: { Label(sidebarText("open", "Open machine"), systemImage: "folder") }
                            } else {
                                Button(sidebarText("clear_filters", "Clear search and filters")) { search = ""; filter = .all }
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading).padding(12)
                    }
                }
            }
            Spacer(minLength: 0)
            DisclosureGroup(isExpanded: $diagnosticsExpanded) {
                VStack(alignment: .leading, spacing: 7) {
                    Label(model.vmhost.isExecutable ? sidebarText("vmhost_found", "VMHost available") : sidebarText("vmhost_missing", "VMHost not found"), systemImage: model.vmhost.isExecutable ? "checkmark.circle" : "exclamationmark.triangle")
                    Text(model.vmhost.url.path).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    Text(AppLocalization.format("sidebar.diagnostics.counts", defaultValue: "%d running · %d paused · %d stopped", arguments: [
                        model.machines.filter { $0.runState == .running }.count,
                        model.machines.filter { $0.runState == .paused }.count,
                        model.machines.filter { $0.runState == .stopped }.count]))
                    Button { model.refresh() } label: { Label(sidebarText("refresh", "Refresh"), systemImage: "arrow.clockwise") }
                }
                .font(.system(size: 14)).foregroundStyle(DesktopStyle.secondary).padding(.top, 7)
            } label: {
                Label(sidebarText("about_diagnostics", "About & Diagnostics"), systemImage: "waveform.path.ecg")
            }
            .font(.caption.weight(.medium)).foregroundStyle(DesktopStyle.secondary)
            .accessibilityIdentifier("sidebar-diagnostics")
        }
        .padding(14)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(DesktopStyle.sidebar)
    }

    private func machineRow(_ machine: MachineController) -> some View {
        let selected = model.selection == machine.id
        return Button {
            model.selection = machine.id
        } label: {
            HStack(spacing: 10) {
                Image(systemName: machine.config?.machineProfile == .windowsX64 ? "square.grid.2x2.fill" : "display")
                    .font(.system(size: machine.config?.machineProfile == .windowsX64 ? 28 : 23, weight: .medium))
                    .foregroundStyle(machine.config?.machineProfile == .windowsX64 ? DesktopStyle.blue : DesktopStyle.secondary)
                    .frame(width: 32, height: 32).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 5) {
                    Text(machine.displayName).font(.system(size: 15, weight: .semibold)).lineLimit(1).foregroundStyle(DesktopStyle.text)
                    MachineStatusBadge(state: machine.runState).font(.system(size: 13, weight: .medium))
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10).padding(.vertical, 9)
            .frame(height: 72, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(focusedMachineID == machine.id ? DesktopStyle.button : (selected ? DesktopStyle.selection : Color.clear), in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
            .overlay(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius).stroke(focusedMachineID == machine.id ? DesktopStyle.bright : .clear, lineWidth: 2))
            .contentShape(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
        }
        .focused($focusedMachineID, equals: machine.id)
        .buttonStyle(SidebarRowButtonStyle())
        .simultaneousGesture(TapGesture(count: 2).onEnded { model.selection = machine.id; tabs.open(machine) })
        .contextMenu { MachineActionButtons(machine: machine, model: model, openMachine: { tabs.open($0) }) }
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityLabel("\(machine.displayName), \(MachinePresentation.stateText(machine.runState)), \(machine.config.map { MachinePresentation.profileText($0.machineProfile) } ?? "")")
        .accessibilityHint(sidebarText("row_hint", "Select to view details. Double-click to open the machine tab."))
        .accessibilityIdentifier("sidebar-machine-\(machine.id)")
    }

    private var detail: some View {
        VStack(spacing: 0) {
            if let machine = model.selected {
                MachineOverview(machine: machine, library: model, tabs: tabs).id(machine.id)
            } else {
                EmptyLibraryView(model: model).frame(maxWidth: .infinity, maxHeight: .infinity).padding(32)
            }
            if let banner = model.banner {
                HStack {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(DesktopStyle.paused)
                    Text(banner).font(.callout).foregroundStyle(DesktopStyle.text).textSelection(.enabled)
                    Spacer()
                    Button(sidebarText("details", "Details")) { model.showBannerDetails = true }
                    Button { model.dismissBanner() } label: { Image(systemName: "xmark") }
                        .accessibilityLabel(sidebarText("dismiss", "Dismiss"))
                }.padding(12).background(DesktopStyle.surface)
            }
            if let memory = model.memoryBanner {
                HStack {
                    Image(systemName: "memorychip").foregroundStyle(DesktopStyle.paused)
                    Text("\(memory.title) — \(memory.message)").font(.caption).foregroundStyle(DesktopStyle.text)
                    Spacer()
                    Button(sidebarText("dismiss", "Dismiss")) { model.dismissMemoryBanner() }
                }.padding(10).background(DesktopStyle.surface)
            }
        }
    }

    private func sidebarText(_ suffix: String, _ fallback: String, _ value: String? = nil) -> String {
        let key = "sidebar.\(suffix)"
        return value.map { AppLocalization.format(key, defaultValue: fallback, arguments: [$0]) }
            ?? AppLocalization.string(key, defaultValue: fallback)
    }
}

private struct SidebarRowButtonStyle: ButtonStyle {
    @State private var isHovering = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(isHovering ? DesktopStyle.button : Color.clear, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
            .opacity(configuration.isPressed ? 0.85 : 1)
            .onHover { isHovering = $0 }
    }
}
