using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;
using System.Runtime.CompilerServices;

static class TypeCompletions
{
    // Each edit creates a new compilation. Cache names only, keyed by the reused DLL image.
    static readonly ConditionalWeakTable<MetadataReference, (string name,string full)[]> indexes = new();

    static IEnumerable<(string name,string full)> UnityNames(IAssemblySymbol assembly, CancellationToken token)
    {
        IEnumerable<(string,string)> Visit(INamespaceSymbol ns) {
            token.ThrowIfCancellationRequested();
            foreach (var type in ns.GetTypeMembers())
                if (type.DeclaredAccessibility==Accessibility.Public && type.Arity==0 && type.CanBeReferencedByName)
                    yield return (type.Name,type.ToDisplayString());
            foreach (var nested in ns.GetNamespaceMembers())
                foreach (var entry in Visit(nested)) yield return entry;
        }
        foreach (var ns in assembly.GlobalNamespace.GetNamespaceMembers())
            if (ns.Name is "UnityEngine" or "UnityEditor" or "TMPro" or "Unity")
                foreach (var entry in Visit(ns)) yield return entry;
    }

    public static IEnumerable<INamedTypeSymbol> UnityTypes(Compilation compilation,string prefix,CancellationToken token)
    {
        IEnumerable<INamedTypeSymbol> Matching(IEnumerable<(string name,string full)> names) {
            foreach (var (name,full) in names)
                if (name.StartsWith(prefix,StringComparison.OrdinalIgnoreCase) &&
                    compilation.GetTypeByMetadataName(full) is {} type) yield return type;
        }
        foreach (var reference in compilation.References) {
            token.ThrowIfCancellationRequested();
            var index = indexes.GetValue(reference,r=>compilation.GetAssemblyOrModuleSymbol(r) is IAssemblySymbol asm
                ? UnityNames(asm,token).ToArray() : []);
            foreach (var type in Matching(index)) yield return type;
        }
        foreach (var type in Matching(UnityNames(compilation.Assembly,token))) yield return type;
    }

    public static IEnumerable<IMethodSymbol> Constructors(SemanticModel model,int position,INamedTypeSymbol type) =>
        type.InstanceConstructors.Where(c=>model.IsAccessible(position,c))
            .OrderByDescending(c=>c.Parameters.Length);

    static INamedTypeSymbol? Target(SemanticModel model,SyntaxToken keyword,CancellationToken token)
    {
        ExpressionSyntax? target = keyword.Parent?.Parent switch {
            AssignmentExpressionSyntax assign => assign.Left,
            EqualsValueClauseSyntax {Parent:VariableDeclaratorSyntax {Parent:VariableDeclarationSyntax declaration}} => declaration.Type,
            EqualsValueClauseSyntax {Parent:PropertyDeclarationSyntax property} => property.Type,
            _ => null
        };
        return target==null ? null : model.GetTypeInfo(target,token).Type as INamedTypeSymbol;
    }

    static bool Derives(INamedTypeSymbol type,INamedTypeSymbol? parent)
    {
        if (parent==null) return false;
        for (var t=type; t!=null; t=t.BaseType)
            if (SymbolEqualityComparer.Default.Equals(parent,t)) return true;
        return false;
    }

    public static object? TryComplete(SemanticModel model,SyntaxToken previous,SourceText source,
        int start,int end,string prefix,CancellationToken token)
    {
        var qualifier = previous.IsKind(SyntaxKind.DotToken) ? previous.Parent as QualifiedNameSyntax : null;
        var keyword = qualifier?.GetFirstToken().GetPreviousToken() ?? previous;
        var creating = keyword.IsKind(SyntaxKind.NewKeyword) && keyword.Parent is BaseObjectCreationExpressionSyntax;
        var componentCall = keyword.IsKind(SyntaxKind.LessThanToken) && keyword.GetPreviousToken().ValueText is
            "GetComponent" or "GetComponents" or "GetComponentInChildren" or "GetComponentsInChildren" or
            "GetComponentInParent" or "GetComponentsInParent" or "AddComponent" or "TryGetComponent";
        if (!creating && !componentCall) return null;
        var compilation = model.Compilation;
        var component = compilation.GetTypeByMetadataName("UnityEngine.Component");
        if (componentCall && component==null) return null;
        var scriptable = compilation.GetTypeByMetadataName("UnityEngine.ScriptableObject");
        var expected = creating ? Target(model,keyword,token) : null;
        var scope = qualifier==null ? null : model.GetSymbolInfo(qualifier.Left,token).Symbol as INamespaceOrTypeSymbol;
        if (qualifier!=null && scope==null) return null;
        var visible = model.LookupNamespacesAndTypes(start,scope).OfType<INamedTypeSymbol>()
            .Where(t=>t.Name.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))
            .ToHashSet<INamedTypeSymbol>(SymbolEqualityComparer.Default);
        IEnumerable<INamedTypeSymbol> candidates = visible;
        if (scope==null) {
            if (prefix.Length>0) candidates=candidates.Concat(UnityTypes(compilation,prefix,token));
            if (expected is {TypeKind:not TypeKind.Error}) candidates=candidates.Prepend(expected);
        }
        var next=end;
        while (next<source.Length && char.IsWhiteSpace(source[next])) next++;
        var addParens = creating && (next==source.Length || source[next] is not ('(' or '{' or '[' or '<'));
        var items = new List<string>();
        var details = new List<string>();
        var snippets = new Dictionary<string,string>();
        var matches = candidates.Where(t=>t.CanBeReferencedByName && t.Name.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))
            .OrderByDescending(t=>SymbolEqualityComparer.Default.Equals(t,expected))
            .ThenByDescending(t=>t.Name.Equals(prefix,StringComparison.OrdinalIgnoreCase))
            .ThenByDescending(visible.Contains)
            .ThenByDescending(t=>t.ContainingNamespace?.Name=="UnityEngine")
            .ThenBy(t=>t.Name,StringComparer.OrdinalIgnoreCase);
        foreach (var type in matches) {
            token.ThrowIfCancellationRequested();
            if (snippets.ContainsKey(type.Name) || type.IsStatic || !model.IsAccessible(start,type) ||
                type.GetAttributes().Any(a=>a.AttributeClass?.ToDisplayString()=="System.ObsoleteAttribute")) continue;
            var isComponent = Derives(type,component);
            if (creating ? type.IsAbstract || type.TypeKind is not (TypeKind.Struct or TypeKind.Class)
                || isComponent || Derives(type,scriptable)
                : !isComponent && (type.TypeKind!=TypeKind.Interface || keyword.GetPreviousToken().ValueText=="AddComponent")) continue;
            var ctor = creating ? Constructors(model,start,type).FirstOrDefault() : null;
            if (creating && ctor==null) continue;
            var insert = scope==null ? type.ToMinimalDisplayString(model,start) : type.Name;
            var openGeneric = type.Arity>0 && type.IsDefinition;
            if (openGeneric) insert=insert.Split('<')[0]+(next<source.Length && source[next]=='<' ? "" : "<$0>");
            items.Add(type.Name);
            details.Add((ctor as ISymbol ?? type).ToDisplayString(SymbolDisplayFormat.MinimallyQualifiedFormat));
            snippets[type.Name]=insert+(addParens ? openGeneric ? "()" : "($0)" : "");
            if (items.Count==120) break;
        }
        return new {start,end,items,details,snippets};
    }
}
