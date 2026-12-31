using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using System.Text;
using System.Text.Json;
using System.Xml.Linq;

Console.OutputEncoding = Console.InputEncoding = new UTF8Encoding(false);
if (args is ["--server"]) {
    var sessions = new List<(string root, AnalysisSession analysis)>();
    Task running = Task.CompletedTask;
    CancellationTokenSource? active = null;
    while (Console.ReadLine() is string line) {
        if (line == "cancel") { active?.Cancel(); continue; }
        await running;
        active?.Dispose();
        active = new CancellationTokenSource();
        var token = active.Token;
        var input = line;
        running = Task.Run(() => {
            try {
                var job = JsonSerializer.Deserialize<Job>(input) ?? throw new InvalidDataException("Empty request");
                var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(job.root));
                var index = sessions.FindIndex(x => StringComparer.OrdinalIgnoreCase.Equals(x.root, root));
                var session = index < 0 ? new AnalysisSession() : sessions[index].analysis;
                if (index >= 0) sessions.RemoveAt(index);
                sessions.Add((root,session));
                if (sessions.Count > 2) sessions.RemoveAt(0);
                var result = session.Analyze(root, job.file, job.request, token);
                Console.WriteLine(JsonSerializer.Serialize(new {result, session.TreeHits, session.ReferenceHits}));
            } catch (OperationCanceledException) {
                Console.WriteLine("""{"serviceError":"Roslyn isteği yenilendi"}""");
            } catch (Exception e) {
                Console.WriteLine(JsonSerializer.Serialize(new {serviceError = e.Message}));
            }
        });
    }
    await running;
    active?.Dispose();
    return 0;
}
try {
    var request = args.Contains("--stdin") ? JsonSerializer.Deserialize<Request>(Console.In.ReadToEnd()) ?? new Request() : new Request();
    Console.WriteLine(JsonSerializer.Serialize(new AnalysisSession().Analyze(args[0], args[1], request)));
    return 0;
} catch (Exception e) {
    Console.Error.WriteLine(e.Message);
    return 1;
}

record Job(string root, string file, Request request);

sealed class AnalysisSession
{
    // Retain only the previous compilation's inputs. Unsaved buffers never reach disk.
    Dictionary<string, (string text, SyntaxTree tree)> lastSources = new();
    Dictionary<string, (DateTime modified, long length, MetadataReference reference)> lastReferences = new();
    public int TreeHits {get; private set;}
    public int ReferenceHits {get; private set;}

    public object Analyze(string directory, string filename, Request request, CancellationToken cancellation = default)
    {
        cancellation.ThrowIfCancellationRequested();
        var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory)) + Path.DirectorySeparatorChar;
        var target = Path.GetFullPath(filename, root);
        bool Local(string path) {
            if (!path.StartsWith(root, StringComparison.OrdinalIgnoreCase)) return false;
            for (var item = path; item.Length >= root.Length; item = Path.GetDirectoryName(item)!)
                if ((File.GetAttributes(item) & FileAttributes.ReparsePoint) != 0) return false;
            return true;
        }
        if (!Local(target) || !target.EndsWith(".cs", StringComparison.OrdinalIgnoreCase)) throw new InvalidDataException("C# dosyası proje içinde olmalı.");
        var options = CSharpParseOptions.Default;
        var sources = new Dictionary<string, (string text, SyntaxTree tree)>(StringComparer.OrdinalIgnoreCase);
        var references = new Dictionary<string, (DateTime modified, long length, MetadataReference reference)>(StringComparer.OrdinalIgnoreCase);
        TreeHits = ReferenceHits = 0;
        SyntaxTree Source(string path, string text) {
            SyntaxTree parsed;
            if (lastSources.TryGetValue(path, out var prior) && prior.tree.Options.Equals(options) && prior.text == text) {
                parsed = prior.tree;
                TreeHits++;
            } else {
                parsed = CSharpSyntaxTree.ParseText(text, options, path, cancellationToken: cancellation);
            }
            sources[path] = (text, parsed);
            return parsed;
        }
        MetadataReference Reference(string path) {
            var info = new FileInfo(path);
            var stamp = info.LastWriteTimeUtc;
            var length = info.Length;
            MetadataReference reference;
            if (lastReferences.TryGetValue(path, out var prior) && prior.modified == stamp && prior.length == length) {
                reference = prior.reference;
                ReferenceHits++;
            } else {
                // Keep Unity free to replace assemblies between requests.
                reference = MetadataReference.CreateFromImage(File.ReadAllBytes(path), filePath: path);
            }
            references[path] = (stamp, length, reference);
            return reference;
        }
        var trees = new List<SyntaxTree>();
        var refs = new List<MetadataReference>();
        int missing = 0;
        string? project = null;
        foreach (var file in Directory.EnumerateFiles(root, "*.csproj").OrderByDescending(File.GetLastWriteTimeUtc)) {
            cancellation.ThrowIfCancellationRequested();
            if (!Local(file)) continue;
            var xml = XDocument.Load(file);
            IEnumerable<XElement> Nodes(string key) => xml.Descendants().Where(n => n.Name.LocalName == key);
            IEnumerable<string> Includes(string key) => Nodes(key).Select(x => (string?)x.Attribute("Include"))
                .OfType<string>().Where(s => !s.Contains('*') && !s.Contains("$(")).Select(s => Path.GetFullPath(s, root));
            var paths = Includes("Compile").ToArray();
            if (!paths.Contains(target, StringComparer.OrdinalIgnoreCase)) continue;
            project = Path.GetFileName(file);
            if (LanguageVersionFacts.TryParse(Nodes("LangVersion").FirstOrDefault()?.Value, out var lang))
                options = options.WithLanguageVersion(lang);
            options = options.WithPreprocessorSymbols(Nodes("DefineConstants").SelectMany(n => n.Value.Split(';'))
                .Select(x => x.Trim()).Where(SyntaxFacts.IsValidIdentifier).Distinct());
            foreach (var path in paths.Distinct(StringComparer.OrdinalIgnoreCase)) {
                cancellation.ThrowIfCancellationRequested();
                if (StringComparer.OrdinalIgnoreCase.Equals(path,target)) continue;
                if (!File.Exists(path) || !Local(path)) { missing++; continue; }
                trees.Add(Source(path, File.ReadAllText(path)));
            }
            var runtime = System.Runtime.InteropServices.RuntimeEnvironment.GetRuntimeDirectory();
            var unity = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"Unity") + Path.DirectorySeparatorChar;
            var libraries = Nodes("HintPath").Select(n => n.Value).Where(s => !s.StartsWith(@"\\"))
                .Select(s => Path.GetFullPath(s, root))
                .Concat(Includes("ProjectReference").Select(s => Path.Combine(root,"Library","ScriptAssemblies",Path.GetFileNameWithoutExtension(s)+".dll")));
            foreach (var path in libraries.Distinct(StringComparer.OrdinalIgnoreCase)) {
                cancellation.ThrowIfCancellationRequested();
                if (!path.EndsWith(".dll",StringComparison.OrdinalIgnoreCase)) { missing++; continue; }
                var installed = path.StartsWith(runtime, StringComparison.OrdinalIgnoreCase) ||
                                path.StartsWith(unity, StringComparison.OrdinalIgnoreCase);
                if ((!installed && !path.StartsWith(root, StringComparison.OrdinalIgnoreCase)) ||
                    !File.Exists(path) || (!installed && !Local(path))) {
                    missing++; continue;
                }
                refs.Add(Reference(path));
            }
            break;
        }
        var tree = Source(target, request.buffer ?? File.ReadAllText(target));
        trees.Add(tree);
        lastSources = sources;
        lastReferences = references;
        var compilation = CSharpCompilation.Create(Path.GetFileNameWithoutExtension(project) ?? "Source", trees, refs,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe:true));
        if (request.op is "complete" or "definition" or "references" or "rename"
            or "structure" or "selection" or "parameters" or "fixes" or "format") {
            if (refs.Count == 0) compilation = compilation.AddReferences(Reference(typeof(object).Assembly.Location));
            return Navigation.Run(compilation,tree,root,request,cancellation);
        }
        var diagnostics = refs.Count == 0 ? tree.GetDiagnostics(cancellation) : compilation.GetSemanticModel(tree).GetDiagnostics(cancellationToken: cancellation)
            .Concat(Fixes.External(compilation, tree, cancellation));
        var issues = diagnostics.Where(d => d.Severity is DiagnosticSeverity.Error or DiagnosticSeverity.Warning || d.Id == "CS8019")
            .Select(d => {
                var point = d.Location.GetLineSpan().StartLinePosition;
                return new { line = point.Line+1, column = point.Character+1, id = d.Id, severity = d.Severity.ToString(), message = d.GetMessage() };
            });
        if (refs.Count > 0)
            issues = issues.Concat(Fixes.Unity(compilation.GetSemanticModel(tree), cancellation)
                .Select(x => new { x.line, x.column, x.id, severity = "Warning", x.message }));
        return new {project, semantic = refs.Count > 0, missing, issues};
    }
}
