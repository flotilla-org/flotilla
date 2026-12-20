// TCCProbe.app's main program: registers, unregisters and reports the bundled
// probe LaunchAgents through SMAppService. See ../README.md for the protocol.
import Foundation
import ServiceManagement

let agents = [
    "A": "work.flotilla.tccprobe.agent-a.plist",
    "B": "work.flotilla.tccprobe.agent-b.plist",
    "D": "work.flotilla.tccprobe.agent-d.plist",
]

func describe(_ status: SMAppService.Status) -> String {
    switch status {
    case .notRegistered: return "notRegistered"
    case .enabled: return "enabled"
    case .requiresApproval: return "requiresApproval"
    case .notFound: return "notFound"
    @unknown default: return "unknown(\(status.rawValue))"
    }
}

func usage() -> Never {
    FileHandle.standardError.write("usage: TCCProbe register|unregister|status [A|B|D ...]\n".data(using: .utf8)!)
    exit(64)
}

var args = Array(CommandLine.arguments.dropFirst())
let verb = args.isEmpty ? "status" : args.removeFirst()
let selected = args.isEmpty ? agents.keys.sorted() : args
var failed = false
for key in selected {
    guard let plist = agents[key] else { usage() }
    let service = SMAppService.agent(plistName: plist)
    do {
        switch verb {
        case "register": try service.register()
        case "unregister": try service.unregister()
        case "status": break
        default: usage()
        }
        print("\(key) \(plist): \(describe(service.status))")
    } catch {
        failed = true
        print("\(key) \(plist): \(verb) failed: \(error) (status \(describe(service.status)))")
    }
}
if verb == "register" && selected.contains(where: { agents[$0].map { SMAppService.agent(plistName: $0).status == .requiresApproval } ?? false }) {
    SMAppService.openSystemSettingsLoginItems()
}
exit(failed ? 1 : 0)
