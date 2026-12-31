#if UNITY_EDITOR
using System;
using System.Collections;
using System.IO;
using System.Collections.Generic;
using System.Text;
using UnityEditor.Compilation;
using UnityEditor;
using UnityEngine;
#if UNITY_EDITOR_WIN
using System.Runtime.InteropServices;
#endif

// Native Windows panels receive their own input. Only the optional JPEG preview needs WaitForEndOfFrame.
// Remove Assets/Editor/NewTerminalGameView.cs to uninstall.
[InitializeOnLoad]
internal static class NewTerminalGameView
{
    static readonly string Cache = Path.Combine(Application.dataPath, "..", "Library", "NewTerminal");
    static readonly string Request = Path.Combine(Cache, "preview.request");
    static readonly string Frame = Path.Combine(Cache, "preview.jpg");
    static MonoBehaviour runner;
    static Coroutine pending;
    static double next, scheduled;

    [Serializable] sealed class Entry
    {
        public string kind, message, stack, file;
        public int line;
    }
    [Serializable] sealed class State
    {
        public bool playing, paused, compiling;
        public string panelError = "";
        public string token = Guid.NewGuid().ToString("N").Substring(0, 16);
        public List<Entry> entries = new List<Entry>();
    }
    [Serializable] sealed class Command
    {
        public string token = "", action = "";
    }

    static readonly string Library = Path.GetFullPath(Path.Combine(Application.dataPath, "..", "Library"));
    static readonly string Root = Path.GetDirectoryName(Library).Replace('\\','/') + "/";
    static readonly string Heartbeat = Path.Combine(Cache, "bridge.request");
    static readonly string Output = Path.Combine(Cache, "bridge.json");
    static readonly string CommandPath = Path.Combine(Cache, "command.json");
    static readonly State Bridge = new State();
    static double nextPoll, publish;
    static bool dirty = true;
    const string HistoryKey = "NewTerminal.Bridge.Logs.v1";

    static bool Safe(string path) => (File.GetAttributes(path) & FileAttributes.ReparsePoint) == 0;
    static bool Fresh(string path, double seconds)
    {
        if (!File.Exists(path) || !Safe(path)) return false;
        double age = (DateTime.UtcNow - File.GetLastWriteTimeUtc(path)).TotalSeconds;
        return age >= -0.1 && age < seconds;
    }
    static bool SafeCache() => Directory.Exists(Cache) && Safe(Library) && Safe(Cache);

    static string Clip(string value, int limit)
    {
        if (string.IsNullOrEmpty(value)) return "";
        if (value.Length <= limit) return value;
        if (char.IsHighSurrogate(value[limit-1])) --limit;
        return value.Substring(0, limit);
    }

    static string Relative(string file)
    {
        file = (file ?? "").Replace('\\','/');
        if (file.StartsWith(Root, StringComparison.OrdinalIgnoreCase)) file = file.Substring(Root.Length);
        if (!(file.StartsWith("Assets/", StringComparison.Ordinal) || file.StartsWith("Packages/", StringComparison.Ordinal))
            || file.Length > 320 || file.Contains("..") || file.Contains(":")) return "";
        return file;
    }

    static void Add(string kind, string message, string stack, string path, int line)
    {
        if (Bridge.entries.Count >= 150) Bridge.entries.RemoveAt(0);
        Bridge.entries.Add(new Entry { kind = kind, message = Clip(message, 720), stack = Clip(stack, 1024),
            file = Relative(path), line = Math.Max(line, 0) });
        dirty = true;
    }
    static void Log(string message, string stack, LogType type)
    {
        string kind = type == LogType.Log ? "log" : type == LogType.Warning ? "warning" : "error";
        string path = "";
        int line = 0;
        foreach (string frame in Clip(stack, 4096).Split('\n'))
        {
            int start = frame.IndexOf("(at ", StringComparison.Ordinal);
            int colon = frame.LastIndexOf(':'), end = frame.LastIndexOf(')');
            if (start < 0 || colon <= start + 4 || end <= colon) continue;
            path = Relative(frame.Substring(start + 4, colon - start - 4));
            if (path.Length != 0 && int.TryParse(frame.Substring(colon + 1, end - colon - 1), out line)) break;
        }
        Add(kind, message, stack, path, line);
    }

    static void Consume()
    {
        if (!File.Exists(CommandPath) || !Safe(CommandPath)) return;
        string claimed = CommandPath + "." + Guid.NewGuid().ToString("N");
        File.Move(CommandPath, claimed);
        Command cmd;
        try
        {
            if (!Fresh(claimed, 2)) return;
            using (var file = File.OpenRead(claimed))
            using (var reader = new BinaryReader(file))
            {
                byte[] bytes = reader.ReadBytes(1025);
                if (bytes.Length > 1024) return;
                cmd = JsonUtility.FromJson<Command>(Encoding.UTF8.GetString(bytes));
            }
        }
        finally { File.Delete(claimed); }
        if (cmd == null || cmd.token != Bridge.token || !Fresh(Heartbeat, 2)) return;
        if (cmd.action == "clear") { Bridge.entries.Clear(); dirty = true; return; }
        if (EditorApplication.isCompiling || EditorApplication.isUpdating) return;
        bool playing = EditorApplication.isPlaying, paused = EditorApplication.isPaused;
        switch (cmd.action)
        {
            case "play" when !EditorApplication.isPlayingOrWillChangePlaymode: EditorApplication.isPlaying = true; break;
            case "stop" when playing: EditorApplication.isPlaying = false; break;
            case "pause" when playing && !paused: EditorApplication.isPaused = true; break;
            case "resume" when playing && paused: EditorApplication.isPaused = false; break;
            case "step" when playing && paused: EditorApplication.Step(); break;
        }
    }

#if UNITY_EDITOR_WIN
    [Serializable] sealed class Slot
    {
        public string name = "";
        public long host = 0;
        public bool dragging = false;
        public int x = 0, y = 0, width = 0, height = 0;
    }
    [Serializable] sealed class Layout
    {
        public string token = "";
        public int pid = 0;
        public long shell = 0;
        public bool hideMain = false;
        public Slot[] slots = null;
    }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int x, y; }
    [StructLayout(LayoutKind.Sequential)] struct Bounds { public int left, top, right, bottom; }
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref Point point);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out Bounds bounds);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out Bounds bounds);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern IntPtr GetActiveWindow();
    delegate bool VisitWindow(IntPtr handle, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumThreadWindows(uint thread, VisitWindow visit, IntPtr data);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder name, int length);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int mode);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr h, string name);
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr SetParent(IntPtr h, IntPtr parent);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
    [DllImport("user32.dll")] static extern IntPtr GetWindowLongPtrW(IntPtr h, int index);
    [DllImport("user32.dll")] static extern IntPtr SetWindowLongPtrW(IntPtr h, int index, IntPtr value);
    [DllImport("user32.dll")] static extern IntPtr GetWindowDpiAwarenessContext(IntPtr h);
    [DllImport("user32.dll")] static extern int GetAwarenessFromDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern IntPtr GetFocus();
    [DllImport("user32.dll")] static extern IntPtr GetCapture();
    [DllImport("user32.dll")] static extern IntPtr SetFocus(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsChild(IntPtr parent, IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CreateWindowEx(uint ex, string cls, string title,
        uint style, int x, int y, int width, int height, IntPtr parent, IntPtr menu, IntPtr module, IntPtr data);
    [DllImport("user32.dll")] static extern bool SetLayeredWindowAttributes(IntPtr h, uint key, byte alpha, uint flags);
    [DllImport("user32.dll")] static extern bool DestroyWindow(IntPtr h);

    static bool Host(IntPtr h, int expected) => h != IntPtr.Zero && GetWindowThreadProcessId(h, out int pid) != 0
        && pid == expected && GetProp(h, "Shelbay.UnityHost").ToInt64() == pid;

    sealed class Panel
    {
        public EditorWindow window;
        public IntPtr handle;
        public Bounds original;
        public IntPtr parent, owner, style, extended;
        IntPtr surface;
        public bool hidden;
        bool mouseHeld;
        // Add Tab marks every tab as docked even when the same container is still embedded.
        public bool Valid => window && Floating(handle);
        public void Hide(bool hide)
        {
            if (hidden == hide) return;
            if (surface != IntPtr.Zero) ShowWindow(surface, hide ? 0 : 4);
            ShowWindow(handle, hide ? 0 : 4); // SW_HIDE / SW_SHOWNOACTIVATE
            hidden = hide;
            if (!hide && window && window.GetType().FullName == Types["Inspector"]) selectionChanged = true;
        }
        public void Embed(IntPtr host, Slot slot, Point origin)
        {
            const long popupAndFrame = 0x80CF0000, child = 0x40000000, visible = 0x10000000;
            bool changed = parent != host || GetParent(surface) != host || GetParent(handle) != surface
                || (GetWindowLongPtrW(handle,-16).ToInt64() & (child | popupAndFrame)) != child;
            if (changed)
            {
                if (GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(handle)) !=
                    GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(host)))
                    throw new InvalidOperationException("Unity ve Shelbay ekran Ã¶lÃ§eklendirme modlarÄ± uyuÅŸmuyor.");
                Hide(true);
                // GPUI has no redirection bitmap. Give the live Unity HWND its own opaque child surface.
                if (surface == IntPtr.Zero)
                {
                    const uint layered = 0x80000, childClipped = 0x46000000;
                    surface = CreateWindowEx(layered, "Static", "Shelbay.UnitySurface", childClipped,
                        slot.x,slot.y,slot.width,slot.height,host,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero);
                    if (surface == IntPtr.Zero || !SetLayeredWindowAttributes(surface,0,255,2))
                        throw new InvalidOperationException("Unity gÃ¶rÃ¼ntÃ¼ alanÄ± oluÅŸturulamadÄ±.");
                }
                else if (GetParent(surface) != host) SetParent(surface,host);
                // SetParent leaves WS_POPUP, WS_CHILD and the non-client frame unchanged.
                SetWindowLongPtrW(handle, -16, new IntPtr((style.ToInt64() & ~(popupAndFrame | visible)) | child));
                SetWindowLongPtrW(handle, -20, new IntPtr(extended.ToInt64() & ~0x40389L));
                SetParent(handle, surface);
                if (GetParent(surface) != host || GetParent(handle) != surface || (GetWindowLongPtrW(handle,-16).ToInt64() & child) == 0)
                    throw new InvalidOperationException("Windows Unity penceresini baÄŸlayamadÄ±.");
                parent = host;
            }
            if (changed || !GetWindowRect(handle,out Bounds rect) || rect.left != origin.x || rect.top != origin.y
                || rect.right-rect.left != slot.width || rect.bottom-rect.top != slot.height)
            {
                if (!SetWindowPos(surface,IntPtr.Zero,slot.x,slot.y,slot.width,slot.height,0x10)
                    || !SetWindowPos(handle,IntPtr.Zero,0,0,slot.width,slot.height,changed ? 0x30u : 0x10u))
                    throw new InvalidOperationException("Unity paneli boyutlandÄ±rÄ±lamadÄ±.");
            }
            if (!hidden && !IsWindowVisible(handle)) ShowWindow(handle,4);
            // Let Shelbay receive docking drops without stopping Game or reactivating this window.
            long styleEx = GetWindowLongPtrW(surface,-20).ToInt64();
            const long transparent = 0x20;
            if (((styleEx & transparent) != 0) != slot.dragging)
            {
                SetWindowLongPtrW(surface,-20,new IntPtr(styleEx ^ transparent));
                SetLayeredWindowAttributes(surface,0,slot.dragging ? (byte)100 : (byte)255,2);
            }
            bool down = GetAsyncKeyState(1) < 0;
            bool clicked = down && !mouseHeld && !hidden && !changed;
            mouseHeld = down;
            Hide(false);
            if (slot.dragging || GetForegroundWindow() != host || GetCapture() == host) return;
            // Popup menus can overlap the panel. Never steal focus from their controls.
            var focused = GetFocus();
            if (focused == handle || IsChild(handle,focused)) return;
            if (focused != IntPtr.Zero && focused != host && !IsChild(host,focused)) return;
            if (!clicked || !GetCursorPos(out Point p)) return;
            var hit = WindowFromPoint(p);
            if ((hit == handle || IsChild(handle,hit)) && !window.docked)
            {
                window.Focus();
                if (!IsChild(handle, GetFocus())) SetFocus(handle);
                window.Repaint();
            }
        }
        public void Release()
        {
            if (Floating(handle))
            {
                Hide(true);
                SetParent(handle, IntPtr.Zero);
                SetWindowLongPtrW(handle, -16, style);
                SetWindowLongPtrW(handle, -20, extended);
                SetWindowLongPtrW(handle, -8, owner);
                SetWindowPos(handle, IntPtr.Zero, original.left, original.top,
                    original.right-original.left, original.bottom-original.top, 0x34);
                ShowWindow(handle,4);
            }
            if (surface != IntPtr.Zero && GetParent(handle) != surface) DestroyWindow(surface);
            surface = IntPtr.Zero;
            parent = IntPtr.Zero;
        }
    }

    static readonly string PanelPath = Path.Combine(Cache, "panels.json");
    static readonly int EditorPid = System.Diagnostics.Process.GetCurrentProcess().Id;
    static readonly Dictionary<string, Panel> Panels = new Dictionary<string, Panel>();
    static readonly Dictionary<string, string> Failed = new Dictionary<string, string>();
    static readonly Dictionary<string, (EditorWindow window, double start)> Waiting = new Dictionary<string, (EditorWindow, double)>();
    static readonly Dictionary<string, string> Types = new Dictionary<string, string> {
        {"Game","UnityEditor.GameView"}, {"Recorder","UnityEditor.Recorder.RecorderWindow"},
        {"Scene","UnityEditor.SceneView"}, {"Inspector","UnityEditor.InspectorWindow"},
        {"Hierarchy","UnityEditor.SceneHierarchyWindow"}, {"Project Browser","UnityEditor.ProjectBrowser"},
        {"Unity Console","UnityEditor.ConsoleWindow"}, {"Animation","UnityEditor.AnimationWindow"},
        {"Animator","UnityEditor.Graphs.AnimatorControllerTool"}, {"Profiler","UnityEditor.ProfilerWindow"},
        {"Audio Mixer","UnityEditor.AudioMixerWindow"}, {"Lighting","UnityEditor.LightingWindow"}
    };
    const string Drop = "Unityâ€™den al";
    static double nextPanels;
    static DateTime lastLayout;
    static Layout layout;
    static IntPtr hiddenMain;
    const string LayoutKey = "Shelbay.UnityLayout.v1";
    static string snapshot = SessionState.GetString(LayoutKey, "");
    static double restoreAfter;
    static readonly Type WindowLayout = typeof(EditorWindow).Assembly.GetType("UnityEditor.WindowLayout");
    const System.Reflection.BindingFlags StaticMethods = System.Reflection.BindingFlags.Static
        | System.Reflection.BindingFlags.NonPublic | System.Reflection.BindingFlags.Public;

    static System.Reflection.MethodInfo LayoutLoader()
    {
        Type b = typeof(bool);
        return WindowLayout?.GetMethod("LoadWindowLayout", StaticMethods, null, new[]{typeof(string),b,b,b}, null)
            ?? WindowLayout?.GetMethod("LoadWindowLayout", StaticMethods, null, new[]{typeof(string),b,b,b,b}, null);
    }

    static void SaveLayout()
    {
        if (snapshot.Length != 0) return;
        var save = WindowLayout?.GetMethod("SaveWindowLayout", StaticMethods, null, new[]{typeof(string)}, null);
        if (save == null || LayoutLoader() == null || !SafeCache())
            throw new InvalidOperationException("Unity dÃ¼zeni yedeklenemedi. Panel taÅŸÄ±nmadÄ±.");
        string id = Guid.NewGuid().ToString("N");
        string path = Path.Combine(Cache, id + ".wlt");
        save.Invoke(null, new object[]{path});
        if (!File.Exists(path) || !Safe(path) || new FileInfo(path).Length == 0)
            throw new IOException("Unity dÃ¼zen dosyasÄ± oluÅŸturulamadÄ±.");
        SessionState.SetString(LayoutKey, id);
        snapshot = id;
    }

    static void RestoreLayout(double now)
    {
        if (snapshot.Length == 0 || now < restoreAfter || Panels.Count != 0
            || (layout != null && layout.slots.Length != 0)
            || EditorApplication.isCompiling || EditorApplication.isUpdating) return;
        restoreAfter = now + 1;
        foreach (var window in UnityEngine.Resources.FindObjectsOfTypeAll<EditorWindow>())
            if (window && window.hasUnsavedChanges) return;
        string path = Path.Combine(Cache, snapshot + ".wlt");
        try
        {
            if (!Guid.TryParseExact(snapshot,"N",out _) || !SafeCache() || !Safe(path))
                throw new IOException("DÃ¼zen yedeÄŸine eriÅŸilemiyor.");
            var load = LayoutLoader();
            // Keep the main HWND and the user's named layout. Unity 6 adds logErrorsToConsole.
            object[] args = load.GetParameters().Length == 4
                ? new object[]{path,false,false,true} : new object[]{path,false,false,true,true};
            if (!(bool)load.Invoke(null,args)) throw new IOException("Unity dÃ¼zeni yÃ¼klenemedi.");
            SessionState.EraseString(LayoutKey);
            snapshot = "";
            File.Delete(path);
        }
        catch (Exception e)
        {
            restoreAfter = double.PositiveInfinity;
            MainVisible(true);
            UnityEngine.Debug.LogWarning("Shelbay: " + e.GetBaseException().Message + " " + path);
        }
    }
    static bool backgroundOverride;
    static void KeepPlaying(bool gameVisible)
    {
        if (!EditorApplication.isPlaying) { backgroundOverride = false; return; }
        if (gameVisible && !Application.runInBackground)
        {
            Application.runInBackground = true;
            backgroundOverride = true;
        }
        else if (!gameVisible && backgroundOverride)
        {
            Application.runInBackground = false;
            backgroundOverride = false;
        }
    }
    static readonly Dictionary<IntPtr, Bounds> DropOrigins = new Dictionary<IntPtr, Bounds>();

    static bool Floating(IntPtr h)
    {
        if (h == IntPtr.Zero || GetWindowThreadProcessId(h, out int pid) == 0 || pid != EditorPid) return false;
        var name = new StringBuilder(128);
        GetClassName(h, name, name.Capacity);
        return name.ToString() == "UnityContainerWndClass";
    }

    static IntPtr FindWindow(EditorWindow window, bool mainWindow = false)
    {
        if (!mainWindow && (!window || window.docked)) return IntPtr.Zero;
        var main = EditorGUIUtility.GetMainWindowPosition();
        var rect = mainWindow ? main : window.position;
        float scale = EditorGUIUtility.pixelsPerPoint;
        IntPtr match = IntPtr.Zero;
        // GUIView.nativeHandle is a Unity pointer on Windows, not an HWND.
        EnumThreadWindows(GetCurrentThreadId(), (h, _) => {
            if (!Floating(h) || !GetWindowRect(h, out Bounds b)) return true;
            if (!mainWindow && Math.Abs(b.left-main.x * scale) < 16 * scale && Math.Abs(b.right-main.xMax * scale) < 16 * scale
                && Math.Abs(b.top-main.y * scale) < 48 * scale && Math.Abs(b.bottom-main.yMax * scale) < 16 * scale)
                return true;
            if (Math.Abs(b.left - rect.x * scale) > 24 * scale
                || Math.Abs(b.top - rect.y * scale) > 96 * scale
                || Math.Abs(b.right - rect.xMax * scale) > 24 * scale
                || Math.Abs(b.bottom - rect.yMax * scale) > 32 * scale) return true;
            if (match != IntPtr.Zero) { match = IntPtr.Zero; return false; }
            match = h;
            return true;
        }, IntPtr.Zero);
        return match;
    }

    static void MainVisible(bool visible)
    {
        if (visible)
        {
            if (Floating(hiddenMain)) ShowWindow(hiddenMain, 4);
            hiddenMain = IntPtr.Zero;
        }
        else if (hiddenMain == IntPtr.Zero)
        {
            var main = FindWindow(null, true);
            if (main == IntPtr.Zero) throw new InvalidOperationException("Unity ana penceresi bulunamadÄ±.");
            hiddenMain = main;
            ShowWindow(main, 0);
        }
    }

    static void ReleaseAll()
    {
        MainVisible(true);
        KeepPlaying(false);
        foreach (var panel in Panels.Values) panel.Release();
        Panels.Clear();
        Failed.Clear();
        Waiting.Clear();
        DropOrigins.Clear();
        layout = null;
    }

    static Panel Attach(Slot slot, Point origin)
    {
        EditorWindow window;
        if (slot.name == Drop)
        {
            SaveLayout();
            // A native title-bar move can block Unity's update loop until mouse-up.
            if (DropOrigins.Count == 0)
            {
                EnumThreadWindows(GetCurrentThreadId(), (h, _) => {
                    if (Floating(h) && GetWindowRect(h, out Bounds start)) DropOrigins[h] = start;
                    return true;
                }, IntPtr.Zero);
                return null;
            }
            window = EditorWindow.focusedWindow;
            var active = GetActiveWindow();
            if (!window || window.docked || active != GetForegroundWindow() || !Floating(active)
                || !GetWindowRect(active, out Bounds b)) return null;
            if (GetAsyncKeyState(1) < 0) return null;
            bool moved = !DropOrigins.TryGetValue(active, out Bounds old) || old.left != b.left || old.top != b.top;
            DropOrigins[active] = b;
            if (!moved || !GetCursorPos(out Point p)
                || p.x < origin.x || p.y < origin.y || p.x >= origin.x+slot.width || p.y >= origin.y+slot.height
                || p.x < b.left || p.x >= b.right || p.y < b.top || p.y > b.top+60) return null;
        }
        else
        {
            if (!Types.TryGetValue(slot.name, out string typeName)) return null;
            Type type = null;
            foreach (var assembly in AppDomain.CurrentDomain.GetAssemblies())
                if ((type = assembly.GetType(typeName, false)) != null) break;
            if (type == null || !typeof(EditorWindow).IsAssignableFrom(type))
                throw new InvalidOperationException(slot.name + " bulunamadÄ±. Unity paketlerini kontrol et.");
            // GetWindow can select another Inspector while the first one is detaching.
            if (!Waiting.TryGetValue(slot.name, out var pending) || !pending.window)
            {
                SaveLayout();
                window = EditorWindow.GetWindow(type, false, null, false);
                Waiting[slot.name] = (window,EditorApplication.timeSinceStartup);
            }
            else window = pending.window;
            // Assigning position undocks the existing Unity tab without creating a second editor.
            if (window.docked && !pending.window)
            {
                window.position = window.position;
                return null;
            }
        }
        var handle = FindWindow(window);
        if (handle == IntPtr.Zero || (slot.name == Drop && handle != GetActiveWindow()) || !GetWindowRect(handle, out Bounds original))
        {
            // Unity can publish the floating window bounds several editor updates after undocking.
            if (slot.name == Drop) return null;
            if (EditorApplication.timeSinceStartup - Waiting[slot.name].start < 3) return null;
            Waiting.Remove(slot.name);
            throw new TimeoutException("Unity penceresi bekleniyor. BaÄŸlantÄ± yeniden deneniyor.");
        }
        Waiting.Remove(slot.name);
        foreach (var other in Panels.Values)
            if (other.handle == handle) throw new InvalidOperationException("Bu pencere zaten baÄŸlÄ±.");
        return new Panel {window=window, handle=handle, original=original, style=GetWindowLongPtrW(handle,-16),
            extended=GetWindowLongPtrW(handle,-20), owner=GetWindow(handle,4)};
    }

    static void Follow(Layout current)
    {
        if (!Host(new IntPtr(current.shell), current.pid)) { ReleaseAll(); return; }
        foreach (var key in new List<string>(Panels.Keys))
        {
            if (Host(Panels[key].parent,current.pid) && Array.Exists(current.slots, s => s.name == key)) continue;
            Panels[key].Release();
            Panels.Remove(key);
        }
        string error = "";
        if (DropOrigins.Count != 0 && !Array.Exists(current.slots, s => s.name == Drop && s.host != 0)) DropOrigins.Clear();
        foreach (string key in new List<string>(Failed.Keys))
            if (!Array.Exists(current.slots, s => s.name == key)) Failed.Remove(key);
        foreach (string key in new List<string>(Waiting.Keys))
            if (!Array.Exists(current.slots, s => s.name == key)) Waiting.Remove(key);
        foreach (var s in current.slots)
        {
            try
            {
                if (Failed.TryGetValue(s.name, out string failure))
                {
                    if (s.host != 0) error = failure;
                    continue;
                }
                var host = new IntPtr(s.host);
                Point p = new Point {x=s.x,y=s.y};
                bool visible = Host(host,current.pid) && !IsIconic(host) && IsWindowVisible(host)
                    && s.width >= 180 && s.height >= 100;
                // Resizing the host can precede the next layout by a frame.
                if (visible && (!GetClientRect(host,out Bounds area) || s.x < 0 || s.y < 0
                    || s.width > area.right-s.x || s.height > area.bottom-s.y || !ClientToScreen(host,ref p))) continue;
                bool added = !Panels.TryGetValue(s.name, out Panel panel);
                if (added)
                {
                    if (!visible) continue;
                    panel = Attach(s,p);
                    if (panel == null) continue;
                    Panels.Add(s.name,panel);
                }
                if (!panel.Valid)
                {
                    // Unity recreates its native windows while restoring a Play Mode layout.
                    panel.Release();
                    Panels.Remove(s.name);
                    continue;
                }
                if (visible) panel.Embed(host,s,p);
                else panel.Hide(true);
            }
            catch (TimeoutException e) { error = e.Message; }
            catch (Exception e)
            {
                if (Panels.TryGetValue(s.name,out Panel failed)) { failed.Release(); Panels.Remove(s.name); }
                Failed[s.name] = error = Clip(e.Message,180);
            }
        }
        bool gameVisible = false;
        foreach (var panel in Panels.Values)
            if (panel.window && !panel.hidden && panel.window.GetType().FullName == Types["Game"]) gameVisible = true;
        KeepPlaying(gameVisible);
        try { MainVisible(!current.hideMain || error.Length != 0); }
        catch (InvalidOperationException e) { error = e.Message; }
        if (Bridge.panelError != error) { Bridge.panelError = error; dirty = true; }
    }

    static void SyncPanels(double now)
    {
        if (now < nextPanels) return;
        nextPanels = now + (layout == null ? .25 : .05);
        try
        {
            if (layout != null && !Host(new IntPtr(layout.shell), layout.pid)) { ReleaseAll(); return; }
            if (!SafeCache()) { if (layout != null) ReleaseAll(); return; }
            if (!Fresh(PanelPath, 3))
            {
                // A modal editor can delay bridge.json while Shelbay still renews its heartbeat.
                if (layout != null && !(Fresh(Heartbeat,2) && Fresh(PanelPath,10) && Host(new IntPtr(layout.shell),layout.pid)))
                    ReleaseAll();
                return;
            }
            var stamp = File.GetLastWriteTimeUtc(PanelPath);
            if (layout == null || stamp != lastLayout)
            {
                if (new FileInfo(PanelPath).Length > 8192) { ReleaseAll(); return; }
                var data = JsonUtility.FromJson<Layout>(File.ReadAllText(PanelPath));
                if (data == null || data.token != Bridge.token || data.slots == null || data.slots.Length > Types.Count+1)
                { ReleaseAll(); return; }
                layout = data;
                lastLayout = stamp;
            }
            if (!EditorApplication.isCompiling && !EditorApplication.isUpdating) Follow(layout);
        }
        catch (IOException) when (layout != null && Fresh(Heartbeat,2) && Host(new IntPtr(layout.shell),layout.pid))
        {
            // Shelbay may have replaced the layout between the timestamp check and read.
        }
        catch (Exception e) { ReleaseAll(); Bridge.panelError = Clip(e.Message,180); dirty = true; }
        finally { RestoreLayout(now); }
    }

    static bool selectionChanged;

    static void RefreshSelection()
    {
        if (!selectionChanged || EditorApplication.isCompiling || EditorApplication.isUpdating) return;
        selectionChanged = false;
        foreach (var panel in Panels.Values)
        {
            if (!panel.window || panel.hidden) continue;
            if (panel.window.GetType().FullName == Types["Inspector"])
            {
                var tracker = ActiveEditorTracker.sharedTracker;
                if (!tracker.isLocked) tracker.ForceRebuild();
            }
            panel.window.Repaint();
        }
    }
#endif

    static void Atomic(string path, byte[] bytes)
    {
        if (!SafeCache() || (File.Exists(path) && !Safe(path))) return;
        string tmp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            using (var stream = new FileStream(tmp, FileMode.CreateNew, FileAccess.Write))
                stream.Write(bytes, 0, bytes.Length);
            if (File.Exists(path)) File.Replace(tmp, path, null);
            else File.Move(tmp, path);
        }
        finally { File.Delete(tmp); }
    }

    static void Sync(double now)
    {
        if (now < nextPoll || Application.isBatchMode) return;
        nextPoll = now + .25;
        try
        {
            if (!SafeCache() || !Fresh(Heartbeat, 2)) return;
            // A locked, partial or stale command must not stall console publication.
            try { Consume(); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
            catch (ArgumentException) { }
            bool playing = EditorApplication.isPlaying, paused = EditorApplication.isPaused, compiling = EditorApplication.isCompiling;
            if (!dirty && now < publish && Bridge.playing == playing && Bridge.paused == paused && Bridge.compiling == compiling) return;
            Bridge.playing = playing;
            Bridge.paused = paused;
            Bridge.compiling = compiling;
            Atomic(Output, Encoding.UTF8.GetBytes(JsonUtility.ToJson(Bridge)));
            dirty = false;
            publish = now + 1.25;
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
        catch (ArgumentException) { }
    }


    static NewTerminalGameView()
    {
        if (Application.isBatchMode) return;
        string history = SessionState.GetString(HistoryKey, "");
        SessionState.EraseString(HistoryKey);
        if (history.Length > 0 && history.Length < 2000000)
        {
            var saved = JsonUtility.FromJson<State>(history);
            if (saved?.entries != null && saved.entries.Count <= 150) Bridge.entries = saved.entries;
        }
        Application.logMessageReceived += Log;
        CompilationPipeline.assemblyCompilationFinished += (_, messages) =>
        {
            foreach (var item in messages)
                Add(item.type == CompilerMessageType.Error ? "error" : "warning", item.message, "", item.file, item.line);
        };
        AssemblyReloadEvents.beforeAssemblyReload += () => SessionState.SetString(HistoryKey, JsonUtility.ToJson(Bridge));
        EditorApplication.update += Tick;
#if UNITY_EDITOR_WIN
        // Let the host renew its token after a domain reload before considering it disconnected.
        if (snapshot.Length != 0) restoreAfter = EditorApplication.timeSinceStartup + 4;
        AssemblyReloadEvents.beforeAssemblyReload += ReleaseAll;
        EditorApplication.quitting += ReleaseAll;
        Selection.selectionChanged += () => selectionChanged = Panels.Count != 0;
#endif
        AssemblyReloadEvents.beforeAssemblyReload += Cancel;
        EditorApplication.playModeStateChanged += state =>
        {
            if (state == PlayModeStateChange.ExitingPlayMode) Cancel();
        };
    }

    static bool Requested()
    {
        if (!EditorApplication.isPlaying || EditorApplication.isPaused || Application.isBatchMode)
            return false;
        try
        {
            return SafeCache() && Fresh(Request, 1.2);
        }
        catch (IOException) { return false; }
        catch (UnauthorizedAccessException) { return false; }
    }

    static void Cancel()
    {
        if (runner && pending != null) runner.StopCoroutine(pending);
        runner = null;
        pending = null;
    }

    static void Tick()
    {
        double now = EditorApplication.timeSinceStartup;
        Sync(now);
#if UNITY_EDITOR_WIN
        SyncPanels(now);
        RefreshSelection();
#endif
        if (now < next) return;
        next = now + 0.33;
        if (!Requested()) { Cancel(); return; }
        // The host may call StopAllCoroutines during a scene transition.
        if (pending != null && now - scheduled > 2) Cancel();
        // Borrow a coroutine scheduler only. Never add a component to a scene.
        if (!runner || !runner.isActiveAndEnabled)
        {
            Cancel();
            foreach (var component in UnityEngine.Object.FindObjectsByType<MonoBehaviour>(FindObjectsSortMode.None))
            {
                if (!component.isActiveAndEnabled || !Application.IsPlaying(component.gameObject)) continue;
                runner = component;
                break;
            }
        }
        if (runner && pending == null)
        {
            scheduled = now;
            pending = runner.StartCoroutine(Capture());
        }
    }

    static IEnumerator Capture()
    {
        yield return new WaitForEndOfFrame();
        pending = null;
        if (!Requested()) yield break;
        var previous = RenderTexture.active;
        RenderTexture full = null, small = null;
        Texture2D pixels = null;
        try
        {
            int w = Screen.width, h = Screen.height;
            if (w < 1 || h < 1) yield break;
            float scale = Mathf.Min(1f, 720f / Mathf.Max(w, h));
            full = RenderTexture.GetTemporary(w, h, 0, RenderTextureFormat.ARGB32);
            ScreenCapture.CaptureScreenshotIntoRenderTexture(full);
            w = Mathf.Max(1, Mathf.RoundToInt(w * scale));
            h = Mathf.Max(1, Mathf.RoundToInt(h * scale));
            small = RenderTexture.GetTemporary(w, h, 0, RenderTextureFormat.ARGB32);
            if (SystemInfo.graphicsUVStartsAtTop)
                Graphics.Blit(full, small, new Vector2(1,-1), new Vector2(0,1));
            else Graphics.Blit(full, small);
            RenderTexture.active = small;
            pixels = new Texture2D(w, h, TextureFormat.RGB24, false);
            pixels.ReadPixels(new Rect(0, 0, w, h), 0, 0, false);
            Atomic(Frame, pixels.EncodeToJPG(75));
        }
        catch (Exception e)
        {
            next = EditorApplication.timeSinceStartup + 5;
            Debug.LogWarning("newTerminal Game View: " + e.Message);
        }
        finally
        {
            RenderTexture.active = previous;
            if (small) RenderTexture.ReleaseTemporary(small);
            if (full) RenderTexture.ReleaseTemporary(full);
            if (pixels) UnityEngine.Object.Destroy(pixels);
        }
    }
}
#endif
