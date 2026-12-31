using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

record Request(string? buffer = null, string? op = null, int? offset = null, string? newName = null);
static class Navigation
{
    static ISymbol? Symbol(SemanticModel model, SyntaxToken token)
    {
        var node = token.Parent;
        if (node == null || !token.IsKind(SyntaxKind.IdentifierToken)) return null;
        var symbol = node is SimpleNameSyntax ? model.GetSymbolInfo(node).Symbol : model.GetDeclaredSymbol(node);
        return symbol is IMethodSymbol method ? (method.ReducedFrom ?? method).OriginalDefinition : symbol?.OriginalDefinition;
    }

    static object Complete(SemanticModel model, int offset, CancellationToken cancellation)
    {
        var source = model.SyntaxTree.GetText(cancellation);
        var syntax = model.SyntaxTree.GetRoot(cancellation);
        var start = offset;
        while (start > 0 && SyntaxFacts.IsIdentifierPartCharacter(source[start - 1])) start--;
        var end = offset;
        while (end < source.Length && SyntaxFacts.IsIdentifierPartCharacter(source[end])) end++;
        object Empty(bool unresolved=false) => new { start, end, unresolved, items=Array.Empty<string>(), details=Array.Empty<string>() };
        if (offset>0) {
            var trivia = syntax.FindTrivia(offset-1);
            var previous = syntax.FindToken(offset-1);
            if (trivia.Kind() is SyntaxKind.SingleLineCommentTrivia or SyntaxKind.MultiLineCommentTrivia
                or SyntaxKind.SingleLineDocumentationCommentTrivia or SyntaxKind.MultiLineDocumentationCommentTrivia
                or SyntaxKind.DisabledTextTrivia || previous.Span.Contains(offset-1) &&
                (previous.Parent is LiteralExpressionSyntax || previous.IsKind(SyntaxKind.InterpolatedStringTextToken)))
                return Empty();
        }
        var prefix = source.ToString(TextSpan.FromBounds(start, offset));
        INamespaceOrTypeSymbol? container = null;
        bool staticOnly = false, shorthand = false;
        var before = start;
        while (before > 0 && char.IsWhiteSpace(source[before-1])) before--;
        if (before > 0 && TypeCompletions.TryComplete(model,syntax.FindToken(before-1),source,start,end,prefix,cancellation) is {} types)
            return types;
        if (before > 0 && source[before - 1] == '.') {
            var dot = syntax.FindToken(before-1);
            ExpressionSyntax? expression = dot.Parent switch {
                MemberAccessExpressionSyntax access => access.Expression,
                QualifiedNameSyntax name => name.Left,
                MemberBindingExpressionSyntax binding => binding.Ancestors().OfType<ConditionalAccessExpressionSyntax>().FirstOrDefault()?.Expression,
                _ => null
            };
            if (expression == null) return Empty(true);
            var receiver = model.GetSymbolInfo(expression,cancellation).Symbol;
            staticOnly = receiver is INamespaceOrTypeSymbol;
            container = receiver as INamespaceOrTypeSymbol ?? model.GetTypeInfo(expression,cancellation).Type;
            if (container == null || container is ITypeSymbol { TypeKind: TypeKind.Error }) {
                // "get." is also a shortcut for in-scope Unity GetComponent methods.
                if (receiver!=null || expression is not IdentifierNameSyntax id ||
                    !id.Identifier.Text.Equals("get",StringComparison.OrdinalIgnoreCase) ||
                    id.Span.End!=before-1 || dot.Parent is not MemberAccessExpressionSyntax) return Empty(true);
                shorthand = true;
                start = id.SpanStart;
                prefix = "Get"+prefix;
                container = null;
            }
        }
        var snippets = new Dictionary<string,string>();
        var line = source.Lines.GetLineFromPosition(start);
        if (container==null && !shorthand && end<=line.End &&
            string.IsNullOrWhiteSpace(source.ToString(TextSpan.FromBounds(line.Start,start))) &&
            string.IsNullOrWhiteSpace(source.ToString(TextSpan.FromBounds(end,line.End))) &&
            syntax.FindToken(start).Parent?.AncestorsAndSelf().OfType<ClassDeclarationSyntax>().FirstOrDefault() is {} cls &&
            cls.OpenBraceToken.Span.End<=start && end<=cls.CloseBraceToken.SpanStart &&
            !cls.Members.Any(m=>m.SpanStart<start && m.Span.End>start) &&
            model.GetDeclaredSymbol(cls,cancellation) is {} declared) {
            for (var parent=declared.BaseType; parent!=null; parent=parent.BaseType) {
                if (parent.ToDisplayString()!="UnityEngine.MonoBehaviour") continue;
                foreach (var callback in new[]{"Awake","Start","Update","FixedUpdate","LateUpdate","OnEnable","OnDisable","OnDestroy"}) {
                    if (callback.StartsWith(prefix,StringComparison.OrdinalIgnoreCase) && declared.GetMembers(callback).IsEmpty)
                        snippets[callback]=$"private void {callback}()\n{{\n    $0\n}}";
                }
                break;
            }
        }
        var symbols = model.LookupSymbols(start,container,includeReducedExtensionMethods:container!=null && !staticOnly);
        cancellation.ThrowIfCancellationRequested();
        var staticContext = container==null && model.GetEnclosingSymbol(start,cancellation)?.IsStatic==true;
        if (shorthand && (staticContext || !symbols.Any(s=>s is IMethodSymbol {Name:"GetComponent",IsStatic:false}))) return Empty();
        var groups = symbols
            .Where(x=>x.CanBeReferencedByName && x.Name.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))
            .Where(x=>container==null ? !staticContext || x.IsStatic || x is ILocalSymbol or IParameterSymbol or INamespaceOrTypeSymbol or ITypeParameterSymbol
                : staticOnly ? x.IsStatic || x is INamespaceOrTypeSymbol : !x.IsStatic && x is not INamespaceOrTypeSymbol)
            .Where(x=>!shorthand || x.Name.StartsWith("GetComponent",StringComparison.Ordinal))
            .Where(x=>!x.GetAttributes().Any(a=>a.AttributeClass is {Name:"ObsoleteAttribute"} c && c.ContainingNamespace.ToDisplayString()=="System"))
            .GroupBy(x=>x.Name)
            .OrderByDescending(g=>g.Key.Equals(prefix,StringComparison.OrdinalIgnoreCase))
            .ThenByDescending(g=>prefix.StartsWith("get",StringComparison.OrdinalIgnoreCase) && g.Key=="GetComponent")
            .ThenByDescending(g=>g.First() is ILocalSymbol or IParameterSymbol)
            .ThenByDescending(g=>container!=null && SymbolEqualityComparer.Default.Equals(g.First().ContainingType,container))
            .ThenBy(g=>g.Key,StringComparer.OrdinalIgnoreCase).Take(120).ToArray();
        var items = snippets.Keys.ToList();
        var details = items.Select(name=>$"Unity · void {name}()").ToList();
        foreach (var group in groups) {
            cancellation.ThrowIfCancellationRequested();
            if (snippets.ContainsKey(group.Key)) continue;
            var item = group.First();
            var label = item.ToDisplayString(SymbolDisplayFormat.MinimallyQualifiedFormat);
            items.Add(SyntaxFacts.GetKeywordKind(group.Key)==SyntaxKind.None || start>0 && source[start-1]=='@' ? group.Key : "@"+group.Key);
            details.Add(group.Count()>1 ? $"{label}  (+{group.Count()-1})" : label);
        }
        // Keep in-scope symbols first. Missing imports are handled by inserting a qualified name.
        if (container==null && !shorthand && prefix.Length>=3 && items.Count<120) {
            var visibleNames = items.ToHashSet();
            var extra = TypeCompletions.UnityTypes(model.Compilation,prefix,cancellation)
                .OrderByDescending(t=>t.Name.Equals(prefix,StringComparison.OrdinalIgnoreCase))
                .ThenByDescending(t=>t.ContainingNamespace.Name=="UnityEngine")
                .ThenBy(t=>t.Name,StringComparer.OrdinalIgnoreCase);
            foreach (var type in extra) {
                cancellation.ThrowIfCancellationRequested();
                if (visibleNames.Contains(type.Name) || !model.IsAccessible(start,type) ||
                    type.GetAttributes().Any(a=>a.AttributeClass?.ToDisplayString()=="System.ObsoleteAttribute")) continue;
                var label = snippets.ContainsKey(type.Name) ? $"{type.Name} ({type.ContainingNamespace})" : type.Name;
                if (snippets.ContainsKey(label)) continue;
                items.Add(label);
                details.Add(type.ToDisplayString());
                snippets[label]=type.ToMinimalDisplayString(model,start);
                if (items.Count==120) break;
            }
        }
        return new { start, end, items, details, snippets };
    }

    public static object Run(CSharpCompilation compilation, SyntaxTree target, string root, Request request, CancellationToken cancellation)
    {
        var model = compilation.GetSemanticModel(target);
        var offset = request.offset ?? 0;
        if (offset < 0 || offset > target.Length) return new { error = "Geçersiz konum." };
        if (request.op == "complete") return Complete(model,offset,cancellation);
        var syntax = target.GetRoot();
        var token = syntax.FindToken(offset);
        if (request.op is "format" or "fixes") return Fixes.Run(model,request.op,offset,cancellation);
        if (request.op == "selection") {
            if (offset > 0 && (!token.Span.Contains(offset) || !token.IsKind(SyntaxKind.IdentifierToken)
                && syntax.FindToken(offset - 1).IsKind(SyntaxKind.IdentifierToken))) token = syntax.FindToken(offset - 1);
            var spans = token.Parent!.AncestorsAndSelf().Select(n => n.Span).Prepend(token.Span)
                .Append(syntax.FullSpan).Where(s => !s.IsEmpty).Distinct().Select(s => new { start=s.Start, end=s.End });
            return new { spans };
        }
        object Entry(SyntaxToken id, string text) {
            var p = target.GetLineSpan(id.Span).StartLinePosition;
            return new {file=Path.GetRelativePath(root,target.FilePath), line=p.Line+1, column=p.Character+1, length=id.Span.Length,text};
        }
        if (request.op == "structure") {
            var members = syntax.DescendantNodes().Select(node => node switch {
                BaseTypeDeclarationSyntax t => t.Identifier,
                MethodDeclarationSyntax m => m.Identifier,
                ConstructorDeclarationSyntax c => c.Identifier,
                PropertyDeclarationSyntax p => p.Identifier,
                VariableDeclaratorSyntax v when v.Parent?.Parent is BaseFieldDeclarationSyntax => v.Identifier,
                DelegateDeclarationSyntax d => d.Identifier,
                EnumMemberDeclarationSyntax e => e.Identifier,
                EventDeclarationSyntax e => e.Identifier,
                _ => default
            }).Where(t => t.RawKind != 0 && !t.IsMissing);
            return new {locations=members.Select(t => Entry(t, model.GetDeclaredSymbol(t.Parent!,cancellation)
                ?.ToDisplayString(SymbolDisplayFormat.MinimallyQualifiedFormat) ?? t.Text))};
        }
        if (request.op == "parameters") {
            var list = syntax.FindToken(Math.Max(0,offset-1)).Parent?.AncestorsAndSelf().OfType<ArgumentListSyntax>().FirstOrDefault();
            if (list?.Parent is not ExpressionSyntax call) return new {error="İmleci çağrı parantezlerinin arasına getir."};
            var info = model.GetSymbolInfo(call,cancellation);
            IEnumerable<ISymbol> methods = call switch {
                InvocationExpressionSyntax invoke => model.GetMemberGroup(invoke.Expression,cancellation),
                BaseObjectCreationExpressionSyntax when model.GetTypeInfo(call,cancellation).Type is INamedTypeSymbol type =>
                    TypeCompletions.Constructors(model,offset,type),
                _ => model.GetMemberGroup(call,cancellation)
            };
            var index = list.Arguments.GetSeparators().Count(s => s.SpanStart < offset) + 1;
            var labels = methods.Concat(info.CandidateSymbols).Prepend(info.Symbol).OfType<IMethodSymbol>()
                .Where(m=>m.MethodKind!=MethodKind.Constructor || model.IsAccessible(offset,m))
                .Select(m => m.ToDisplayString(SymbolDisplayFormat.MinimallyQualifiedFormat)).Distinct();
            return new {locations=labels.Select(label => Entry(list.OpenParenToken,$"{index}. argüman · {label}"))};
        }
        if (!token.IsKind(SyntaxKind.IdentifierToken) && offset > 0) token = syntax.FindToken(offset - 1);
        var symbol = Symbol(model,token);
        if (symbol == null) return new { error = "İmleci bir simgenin üzerine getir." };
        var locations = new List<object>();
        var changes = new List<TextChange>();
        void Add(SyntaxTree tree, TextSpan span) {
            var pos = tree.GetLineSpan(span).StartLinePosition;
            var line = tree.GetText().Lines[pos.Line].ToString().Trim();
            locations.Add(new { file = Path.GetRelativePath(root,tree.FilePath), line = pos.Line + 1, column = pos.Character + 1,
                length = span.Length, text = line.Length > 180 ? line[..180] + "…" : line });
            if (request.op == "rename") changes.Add(new TextChange(span,request.newName!));
        }
        if (request.op == "definition") {
            foreach (var loc in symbol.Locations)
                if (loc.SourceTree != null) Add(loc.SourceTree,loc.SourceSpan);
            return new {locations};
        }
        if (request.op == "rename") {
            if (symbol.Locations.Any(loc => loc.SourceTree != target))
                return new {error = "Simge bu dosyada tanımlanmalı."};
            if (symbol is IFieldSymbol field && !field.IsStatic && !field.IsReadOnly && !field.IsConst &&
                field.DeclaredAccessibility == Accessibility.Private &&
                field.GetAttributes().Any(a => a.AttributeClass?.ToDisplayString() == "UnityEngine.SerializeField") &&
                field.DeclaringSyntaxReferences.SingleOrDefault()?.GetSyntax(cancellation).Parent?.Parent
                    is FieldDeclarationSyntax {Declaration.Variables.Count:1} declaration &&
                !field.ContainingType.DeclaringSyntaxReferences.Any(r => r.SyntaxTree != target) &&
                !syntax.DescendantTrivia(descendIntoTrivia:true).Any(t => t.IsKind(SyntaxKind.DisabledTextTrivia)) &&
                compilation.GetTypeByMetadataName("UnityEngine.Serialization.FormerlySerializedAsAttribute") != null) {
                var attr = $"[global::UnityEngine.Serialization.FormerlySerializedAsAttribute(\"{field.Name}\")] ";
                changes.Add(new TextChange(new TextSpan(declaration.SpanStart,0),attr));
            } else if (symbol is not ILocalSymbol)
                return new {error = "Yalnız yerel değişkenler ve tek dosyadaki private [SerializeField] alanları desteklenir."};
            var name = request.newName;
            if (string.IsNullOrWhiteSpace(name) || name.StartsWith('@') || !SyntaxFacts.IsValidIdentifier(name)
                || SyntaxFacts.GetKeywordKind(name) != SyntaxKind.None || SyntaxFacts.GetContextualKeywordKind(name) != SyntaxKind.None)
                return new {error = "Geçerli bir C# değişken adı gir."};
            if (syntax.DescendantTokens().Any(t => t.ValueText == name) || model.LookupSymbols(offset,name:name).Any())
                return new {error = "Bu ad dosyada veya kapsamda zaten kullanılıyor."};
        }
        foreach (var tree in compilation.SyntaxTrees) {
            cancellation.ThrowIfCancellationRequested();
            if (symbol is ILocalSymbol && tree != target) continue;
            var src = tree.GetRoot();
            var other = compilation.GetSemanticModel(tree);
            foreach (var id in src.DescendantTokens().Where(t => t.ValueText == token.ValueText && t.IsKind(SyntaxKind.IdentifierToken))) {
                cancellation.ThrowIfCancellationRequested();
                if (SymbolEqualityComparer.Default.Equals(symbol,Symbol(other,id))) {
                    if (request.op == "rename" && tree != target)
                        return new {error="Başka dosyadaki başvurular nedeniyle işlem yapılamıyor."};
                    Add(tree,id.Span);
                }
            }
        }
        if (request.op == "rename") {
            if (!changes.Any(c => c.Span == token.Span)) return new {error = "Simge yeniden çözümlenemedi."};
            var changed = target.WithChangedText(target.GetText().WithChanges(changes));
            var newModel = compilation.ReplaceSyntaxTree(target,changed).GetSemanticModel(changed);
            var renamed = changed.GetRoot().DescendantTokens().Where(t => t.ValueText == request.newName).ToArray();
            var local = renamed.Length == 0 ? null : Symbol(newModel,renamed[0]);
            if (local?.Kind != symbol.Kind || renamed.Length != locations.Count ||
                renamed.Any(t => !SymbolEqualityComparer.Default.Equals(local,Symbol(newModel,t))) ||
                newModel.GetDiagnostics(cancellationToken: cancellation).Any(d => d.Severity == DiagnosticSeverity.Error))
                return new {error = "Yeniden adlandırma doğrulanamadı. Dosyadaki hataları ve ad çakışmalarını kontrol et."};
            return new {locations, buffer = changed.GetText().ToString(), oldName = token.ValueText, request.newName};
        }
        return new {locations};
    }
}
