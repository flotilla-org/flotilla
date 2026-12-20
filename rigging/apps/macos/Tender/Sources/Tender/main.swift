import Foundation
import TenderApp

guard let command = TenderCommand.parse(Array(CommandLine.arguments.dropFirst())) else {
    FileHandle.standardError.write(Data((TenderCommand.usage + "\n").utf8))
    exit(TenderExit.usage.rawValue)
}
let home = FileManager.default.homeDirectoryForCurrentUser
let runner = TenderRunner(
    agent: .live(),
    legacy: .live(home: home),
    tool: .tender(home: home, bundle: Bundle.main.bundleURL),
    print: { Swift.print($0) }
)
exit(await runner.run(command).rawValue)
