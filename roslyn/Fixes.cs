using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Diagnostics;
using Microsoft.CodeAnalysis.Text;
using System.Collections.Immutable;
using System.Reflection;

record Suggestion(string id, int line, int column, string message, int start, int end, string? replacement);

static class Fixes
{
    // Analyzers execute code. Only an explicit opt-in to a trusted app-side assembly is allowed.
    static readonly Lazy<ImmutableArray<DiagnosticAnalyzer>> analyzers = new(() => {
        var file = Path.Combine(AppContext.BaseDirectory,"Microsoft.Unity.Analyzers.dll");
        if (Environment.GetEnvironmentVariable("NEWTERMINAL_UNITY_ANALYZERS") != "1") return [];
        var assembly = Assembly.LoadFrom(file);
        var list = assembly.GetTypes().Where(t => !t.IsAbstract && typeof(DiagnosticAnalyzer).IsAssignableFrom(t)
            && t.GetCustomAttribute<DiagnosticAnalyzerAttribute>()?.Languages.Contains(LanguageNames.CSharp) == true)
            .Select(t => (DiagnosticAnalyzer)Activator.CreateInstance(t)!).ToImmutableArray();
        if (list.IsEmpty) throw new InvalidDataException("Unity analizörü bulunamadı.");
        return list;
    });

    public static IEnumerable<Diagnostic> External(CSharpCompilation compilation, SyntaxTree tree, CancellationToken token)
    {
        try {
            if (analyzers.Value.IsEmpty) return [];
            return compilation.WithAnalyzers(analyzers.Value).GetAnalyzerDiagnosticsAsync(token).GetAwaiter().GetResult()
                .Where(d => d.Location.SourceTree == tree || d.Location == Location.None);
        } catch (Exception e) when (e is not OperationCanceledException) {
            var descriptor = new DiagnosticDescriptor("NTU05","Unity analizörü","Unity analizörü çalışmadı · {0}",
                "Unity", DiagnosticSeverity.Warning,true);
            return [Diagnostic.Create(descriptor, Location.None, e.Message)];
        }
    }

    static Suggestion At(SyntaxTree tree, TextSpan span, string id, string label, string? text = null) {
        var p = tree.GetLineSpan(span).StartLinePosition;
        return new(id,p.Line+1,p.Character+1,label,span.Start,span.End,text);
    }

    static bool Inherits(ITypeSymbol? type, string name) {
        for (; type != null; type = type.BaseType)
            if (type.ToDisplayString() == name) return true;
        return false;
    }

    static bool HasComments(SyntaxNode node) => node.DescendantTrivia().Any(t =>
        !t.IsKind(SyntaxKind.EndOfLineTrivia) && !t.IsKind(SyntaxKind.WhitespaceTrivia));

    public static IEnumerable<Suggestion> Unity(SemanticModel model, CancellationToken token) {
        if (model.Compilation.GetTypeByMetadataName("UnityEngine.Object") == null) yield break;
        var tree = model.SyntaxTree;
        foreach (var node in tree.GetRoot(token).DescendantNodes()) {
            token.ThrowIfCancellationRequested();
            if (node is MethodDeclarationSyntax method && method.Identifier.ValueText is "Update" or "FixedUpdate" or "LateUpdate"
                && method.ParameterList.Parameters.Count == 0 && model.GetDeclaredSymbol(method,token) is {IsStatic:false, ReturnsVoid:true} symbol
                && Inherits(symbol.ContainingType,"UnityEngine.MonoBehaviour")) {
                if (method.Body?.Statements.Count == 0 && symbol.DeclaredAccessibility == Accessibility.Private
                    && !symbol.IsPartialDefinition && !method.Modifiers.Any(SyntaxKind.PartialKeyword)
                    && method.AttributeLists.Count == 0 && !HasComments(method))
                    yield return At(tree,method.Span,"NTU01",$"Boş {symbol.Name}() metodunu kaldır","");
                foreach (var call in method.DescendantNodes().Where(n => n is InvocationExpressionSyntax or MemberAccessExpressionSyntax)) {
                    var member = model.GetSymbolInfo(call,token).Symbol;
                    if (member is IPropertySymbol {Name:"main"} && member.ContainingType.ToDisplayString()=="UnityEngine.Camera" ||
                        call is InvocationExpressionSyntax && member is IMethodSymbol {Name:"GetComponent" or "FindObjectOfType" or "FindAnyObjectByType" or "FindFirstObjectByType"}
                        && Inherits(member.ContainingType,"UnityEngine.Object"))
                        yield return At(tree,call.Span,"NTU02",$"{symbol.Name} içinde {member.Name} sonucunu önbelleğe almayı değerlendir.");
                }
            }
            if (node is BinaryExpressionSyntax b && (b.IsKind(SyntaxKind.EqualsExpression) || b.IsKind(SyntaxKind.NotEqualsExpression))
                && b.Left is MemberAccessExpressionSyntax access && b.Right.IsKind(SyntaxKind.StringLiteralExpression)
                && model.GetSymbolInfo(access,token).Symbol is IPropertySymbol {Name:"tag"} prop
                && prop.ContainingType.ToDisplayString() is "UnityEngine.Component" or "UnityEngine.GameObject") {
                var op = b.IsKind(SyntaxKind.NotEqualsExpression) ? "!" : "";
                yield return At(tree,b.Span,"NTU03","Etiketi CompareTag ile denetle",HasComments(b) ? null :
                    $"{op}{access.Expression}.CompareTag({b.Right})");
            }
            var left = node switch {
                ConditionalAccessExpressionSyntax cond => cond.Expression,
                BinaryExpressionSyntax bin when bin.IsKind(SyntaxKind.CoalesceExpression) => bin.Left,
                _ => null
            };
            if (left == null || !Inherits(model.GetTypeInfo(left,token).Type,"UnityEngine.Object")) continue;
            string? replacement = null;
            var span = node.Span;
            if (left is IdentifierNameSyntax && model.GetSymbolInfo(left,token).Symbol is ILocalSymbol or IParameterSymbol or IFieldSymbol
                && !HasComments(node)) {
                if (node is ConditionalAccessExpressionSyntax {WhenNotNull: InvocationExpressionSyntax invoke}
                    && invoke.Expression is MemberBindingExpressionSyntax && node.Parent is ExpressionStatementSyntax stmt
                    && !HasComments(stmt)) {
                    span = stmt.Span;
                    replacement = $"{{ if ({left} != null) {{ {left}{invoke}; }} }}";
                } else if (node is BinaryExpressionSyntax coalesce)
                    replacement = $"({left} != null ? {left} : {coalesce.Right})";
            }
            yield return At(tree,span,"NTU04","Unity nesnesi için yok edilme durumunu != null ile denetle",replacement);
        }
    }

    public static object Run(SemanticModel model, string op, int offset, CancellationToken token) {
        var tree = model.SyntaxTree;
        var syntax = (CompilationUnitSyntax)tree.GetRoot(token);
        var source = tree.GetText(token);
        var newline = source.Lines.Count > 1 && source.Lines[0].EndIncludingLineBreak-source.Lines[0].End == 2 ? "\r\n" : "\n";
        if (op == "format") {
            if (syntax.ContainsDiagnostics) return new {error="Önce sözdizimi hatalarını düzelt."};
            var formatted = syntax.NormalizeWhitespace("    ",newline).ToFullString();
            if (source.ToString().EndsWith('\n') && !formatted.EndsWith('\n')) formatted += newline;
            if (!SyntaxFactory.AreEquivalent(syntax,tree.WithChangedText(SourceText.From(formatted)).GetRoot(token)))
                return new {error="Biçimlendirme yapıyı değiştireceği için durduruldu."};
            return new {locations = new[]{At(tree,syntax.FullSpan,"C#","Belgeyi biçimlendir",formatted)}};
        }
        var line = source.Lines.GetLineFromPosition(offset).LineNumber;
        bool Here(int start,int end) => source.Lines.GetLineFromPosition(start).LineNumber <= line &&
            source.Lines.GetLineFromPosition(end).LineNumber >= line;
        var items = Unity(model,token).Where(x => Here(x.start,x.end)).ToList();
        var errors = model.GetDiagnostics(cancellationToken:token);
        foreach (var d in errors) {
            var span = d.Location.SourceSpan;
            if (!Here(span.Start,span.End)) continue;
            if (d.Id=="CS1002" && span.IsEmpty)
                items.Add(At(tree,span,d.Id,"Eksik noktalı virgülü ekle",";"));
            if (d.Id is "CS0103" or "CS1061" && syntax.FindNode(span) is IdentifierNameSyntax identifier) {
                var original = identifier.Identifier.ValueText;
                var receiver = identifier.Parent as MemberAccessExpressionSyntax;
                var container = receiver?.Name == identifier ? model.GetTypeInfo(receiver.Expression,token).Type : null;
                if (original.Length >= 3 && (d.Id=="CS0103" || container != null)) {
                    var symbols = model.LookupSymbols(span.Start,container,includeReducedExtensionMethods:false);
                    foreach (var candidate in symbols.Where(x => x.Kind is SymbolKind.Local or SymbolKind.Parameter or
                        SymbolKind.Method or SymbolKind.Property or SymbolKind.Field).Select(x=>x.Name).Distinct()
                        .Where(x=>SyntaxFacts.IsValidIdentifier(x) && CloseName(original,x))
                        .OrderByDescending(x=>x.Equals(original,StringComparison.OrdinalIgnoreCase)).Take(5))
                        items.Add(At(tree,span,d.Id,$"{original} → {candidate}",candidate));
                }
            }
            if (d.Id=="CS8019" && syntax.FindNode(span) is UsingDirectiveSyntax u && !HasComments(u))
                items.Add(At(tree,u.Span,d.Id,$"Gereksiz {u} satırını kaldır",""));
            if (d.Id is not ("CS0246" or "CS0103") || syntax.FindNode(span) is not SimpleNameSyntax name) continue;
            var namespaces = Candidates(model.Compilation.GlobalNamespace,name.Identifier.ValueText,token)
                .Where(t=>t.Arity==name.Arity && !t.ContainingNamespace.IsGlobalNamespace && t.ContainingType==null)
                .Select(t=>t.ContainingNamespace.ToDisplayString()).Distinct().Take(10);
            var insert = syntax.Usings.LastOrDefault()?.FullSpan.End ?? syntax.Externs.LastOrDefault()?.FullSpan.End
                ?? syntax.GetLeadingTrivia().LastOrDefault(t => t.IsDirective).FullSpan.End;
            foreach (var ns in namespaces) {
                var prefix = insert>0 && source[insert-1]!='\n' ? newline : "";
                items.Add(At(tree,new TextSpan(insert,0),d.Id,$"using {ns}; ekle",$"{prefix}using {ns};{newline}") with {
                    line=line+1,column=span.Start-source.Lines[line].Start+1});
            }
        }
        var oldErrors = errors.Count(d=>d.Severity==DiagnosticSeverity.Error);
        var valid = new List<Suggestion>();
        foreach (var item in items.Distinct()) {
            if (item.replacement == null) { valid.Add(item); continue; }
            var changed = tree.WithChangedText(source.WithChanges(new TextChange(TextSpan.FromBounds(item.start,item.end),item.replacement)));
            var next = model.Compilation.ReplaceSyntaxTree(tree,changed).GetSemanticModel(changed);
            var count = next.GetDiagnostics(cancellationToken:token).Count(d=>d.Severity==DiagnosticSeverity.Error);
            if (count < oldErrors || count == oldErrors && item.id is not ("CS0103" or "CS0246" or "CS1061" or "CS1002")) valid.Add(item);
        }
        return new {locations=valid};
    }

    static bool CloseName(string a,string b) {
        if (a==b || Math.Abs(a.Length-b.Length)>1) return false;
        if (a.Equals(b,StringComparison.OrdinalIgnoreCase)) return true;
        if (a.Length<b.Length) (a,b)=(b,a);
        var i=0;
        while (i<b.Length && a[i]==b[i]) i++;
        if (a.Length!=b.Length) return a.AsSpan(i+1).SequenceEqual(b.AsSpan(i));
        return a.AsSpan(i+1).SequenceEqual(b.AsSpan(i+1)) ||
            i+1<b.Length && a[i]==b[i+1] && a[i+1]==b[i] && a.AsSpan(i+2).SequenceEqual(b.AsSpan(i+2));
    }

    static IEnumerable<INamedTypeSymbol> Candidates(INamespaceSymbol ns,string name,CancellationToken token) {
        token.ThrowIfCancellationRequested();
        return ns.GetTypeMembers(name).Concat(ns.GetNamespaceMembers().SelectMany(child=>Candidates(child,name,token)));
    }
}
