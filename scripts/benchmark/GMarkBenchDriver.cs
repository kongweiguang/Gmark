// @author kongweiguang

// Isolated Windows background-desktop launcher and input driver for the GMark
// editor performance benchmark. It intentionally avoids SendInput, foreground
// activation, clipboard access, and any interaction with the user's desktop.
// All events are posted directly to the benchmark process's HWND on a private
// desktop; timestamps use a shared monotonic Stopwatch clock.

using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace GMarkBench
{
    public class BenchWindow
    {
        public IntPtr Hwnd;
        public int Pid;
        public string ClassName;
        public string Title;
        public bool Visible;
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
        public int ClientWidth;
        public int ClientHeight;
        public int ClientScreenX;
        public int ClientScreenY;
        public int Dpi;
        public bool IsMain;
    }

    public class TraceEntry
    {
        public double HostMs;
        public string Line;
    }

    public class ProcessMetrics
    {
        public bool Alive;
        public long WorkingSetBytes;
        public long PrivateBytes;
        public int HandleCount;
        public int ThreadCount;
        public double CpuTotalSeconds;
        public double TimestampMs;
    }

    public class DesktopSession : IDisposable
    {
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct STARTUPINFO
        {
            public int cb;
            public string lpReserved;
            public string lpDesktop;
            public string lpTitle;
            public int dwX;
            public int dwY;
            public int dwXSize;
            public int dwYSize;
            public int dwXCountChars;
            public int dwYCountChars;
            public int dwFillAttribute;
            public int dwFlags;
            public short wShowWindow;
            public short cbReserved2;
            public IntPtr lpReserved2;
            public IntPtr hStdInput;
            public IntPtr hStdOutput;
            public IntPtr hStdError;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct PROCESS_INFORMATION
        {
            public IntPtr hProcess;
            public IntPtr hThread;
            public int dwProcessId;
            public int dwThreadId;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        private delegate bool EnumProc(IntPtr hwnd, IntPtr lparam);

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr CreateDesktopW(string name, IntPtr dev, IntPtr devmode, int flags, uint access, IntPtr sa);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool CloseDesktop(IntPtr desk);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool EnumDesktopWindows(IntPtr desk, EnumProc cb, IntPtr lparam);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hwnd, StringBuilder sb, int len);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowTextW(IntPtr hwnd, StringBuilder sb, int len);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hwnd);

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);

        [DllImport("user32.dll")]
        private static extern bool GetClientRect(IntPtr hwnd, out RECT rect);

        [DllImport("user32.dll")]
        private static extern bool ClientToScreen(IntPtr hwnd, ref POINT point);

        [DllImport("user32.dll")]
        private static extern uint GetDpiForWindow(IntPtr hwnd);

        [DllImport("user32.dll")]
        private static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr wparam, IntPtr lparam);

        [DllImport("user32.dll")]
        private static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int cx, int cy, uint flags);

        [DllImport("user32.dll")]
        private static extern bool ShowWindow(IntPtr hwnd, int cmd);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool SetProcessDpiAwarenessContext(IntPtr value);

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr GetProcessWindowStation();

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool GetUserObjectInformationW(IntPtr h, int index, StringBuilder sb, int len, out int needed);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool CreateProcessW(string app, StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string cwd, ref STARTUPINFO si, out PROCESS_INFORMATION pi);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CreatePipe(out IntPtr r, out IntPtr w, IntPtr sa, int size);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetHandleInformation(IntPtr h, uint mask, uint flags);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr h);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern uint WaitForSingleObject(IntPtr h, uint ms);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool TerminateProcess(IntPtr h, uint code);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetExitCodeProcess(IntPtr h, out uint code);

        private const uint WM_CLOSE = 0x0010;
        private const uint WM_CHAR = 0x0102;
        private const uint WM_KEYDOWN = 0x0100;
        private const uint WM_KEYUP = 0x0101;
        private const uint WM_MOUSEMOVE = 0x0200;
        private const uint WM_LBUTTONDOWN = 0x0201;
        private const uint WM_LBUTTONUP = 0x0202;
        private const uint WM_RBUTTONDOWN = 0x0204;
        private const uint WM_RBUTTONUP = 0x0205;
        private const uint WM_MOUSEWHEEL = 0x020A;
        private const uint WM_IME_STARTCOMPOSITION = 0x010D;
        private const uint WM_IME_COMPOSITION = 0x010F;
        private const uint WM_IME_ENDCOMPOSITION = 0x010E;

        private const uint SWP_NOZORDER = 0x0004;
        private const uint SWP_NOACTIVATE = 0x0010;

        private static readonly object ClockLock = new object();

        private IntPtr desk = IntPtr.Zero;
        private IntPtr processHandle = IntPtr.Zero;
        private IntPtr threadHandle = IntPtr.Zero;
        private IntPtr stdoutRead = IntPtr.Zero;
        private IntPtr stderrRead = IntPtr.Zero;
        private int pid;
        private string desktopName = "";
        private string stderrPath = "";
        private string stdoutPath = "";
        private readonly List<TraceEntry> trace = new List<TraceEntry>();
        private readonly object traceLock = new object();
        private Thread stderrThread;
        private Thread stdoutThread;
        private volatile bool stopReading = false;
        private bool disposed = false;
        private IntPtr hwnd = IntPtr.Zero;
        private double launchMs;
        private double windowObservedMs;

        // Forces physical-pixel window coordinates before any UIA/System.Drawing
        // call can change the PowerShell host's DPI awareness mid-run.
        public static bool EnablePerMonitorDpiAwareness()
        {
            return SetProcessDpiAwarenessContext(new IntPtr(-4));
        }

        // Shared monotonic clock so host observation timestamps and child trace
        // line arrival can be compared without wall-clock adjustment.
        public static double NowMs()
        {
            return Stopwatch.GetTimestamp() * 1000.0 / Stopwatch.Frequency;
        }

        public DesktopSession(string appPath, string arguments, string profileRoot, string logDirectory, bool perfTrace, bool imeTrace)
        {
            if (!File.Exists(appPath))
            {
                throw new FileNotFoundException("Application not found", appPath);
            }
            Directory.CreateDirectory(profileRoot);
            Directory.CreateDirectory(Path.Combine(profileRoot, "tmp"));
            Directory.CreateDirectory(logDirectory);
            string unique = Guid.NewGuid().ToString("N").Substring(0, 10);
            desktopName = "GMarkBench-" + unique;
            desk = CreateDesktopW(desktopName, IntPtr.Zero, IntPtr.Zero, 0, 0x01FF, IntPtr.Zero);
            if (desk == IntPtr.Zero)
            {
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktopW failed");
            }

            IntPtr outWrite = IntPtr.Zero;
            IntPtr errWrite = IntPtr.Zero;
            if (!CreatePipe(out stdoutRead, out outWrite, IntPtr.Zero, 0))
            {
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(), "CreatePipe(stdout) failed");
            }
            if (!CreatePipe(out stderrRead, out errWrite, IntPtr.Zero, 0))
            {
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(), "CreatePipe(stderr) failed");
            }
            SetHandleInformation(stdoutRead, 1, 0);
            SetHandleInformation(stderrRead, 1, 0);
            SetHandleInformation(outWrite, 1, 1);
            SetHandleInformation(errWrite, 1, 1);
            stdoutPath = Path.Combine(logDirectory, "stdout-" + unique + ".log");
            stderrPath = Path.Combine(logDirectory, "stderr-" + unique + ".log");

            Dictionary<string, string> env = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            foreach (DictionaryEntry entry in Environment.GetEnvironmentVariables())
            {
                env[Convert.ToString(entry.Key)] = Convert.ToString(entry.Value);
            }
            env["GMARK_UI_CHECK_ROOT"] = profileRoot;
            env["TEMP"] = Path.Combine(profileRoot, "tmp");
            env["TMP"] = Path.Combine(profileRoot, "tmp");
            env["GMARK_PERF_TRACE"] = perfTrace ? "1" : "0";
            env["GMARK_IME_TRACE"] = imeTrace ? "1" : "0";
            List<string> keys = new List<string>(env.Keys);
            keys.Sort(StringComparer.OrdinalIgnoreCase);
            StringBuilder block = new StringBuilder();
            foreach (string key in keys)
            {
                block.Append(key).Append('=').Append(env[key]).Append('\0');
            }
            block.Append('\0');
            IntPtr envMem = Marshal.StringToHGlobalUni(block.ToString());

            STARTUPINFO si = new STARTUPINFO();
            si.cb = Marshal.SizeOf(typeof(STARTUPINFO));
            si.lpDesktop = "winsta0\\" + desktopName;
            si.dwFlags = 0x100;
            si.hStdInput = IntPtr.Zero;
            si.hStdOutput = outWrite;
            si.hStdError = errWrite;
            string commandLine = "\"" + appPath + "\"";
            if (!String.IsNullOrEmpty(arguments))
            {
                commandLine += " " + arguments;
            }
            StringBuilder cmd = new StringBuilder(commandLine);
            PROCESS_INFORMATION pi = new PROCESS_INFORMATION();
            launchMs = NowMs();
            bool ok = CreateProcessW(
                appPath,
                cmd,
                IntPtr.Zero,
                IntPtr.Zero,
                true,
                0x00000400,
                envMem,
                Path.GetDirectoryName(appPath),
                ref si,
                out pi);
            int createError = Marshal.GetLastWin32Error();
            Marshal.FreeHGlobal(envMem);
            CloseHandle(outWrite);
            CloseHandle(errWrite);
            if (!ok)
            {
                throw new System.ComponentModel.Win32Exception(createError, "CreateProcessW failed");
            }
            processHandle = pi.hProcess;
            threadHandle = pi.hThread;
            pid = pi.dwProcessId;
            stopReading = false;
            stderrThread = new Thread(ReadStderrLoop);
            stderrThread.IsBackground = true;
            stderrThread.Start();
            stdoutThread = new Thread(ReadStdoutLoop);
            stdoutThread.IsBackground = true;
            stdoutThread.Start();
        }

        // Drains the child's stderr continuously so verbose trace output can never
        // block the GUI process or distort interaction timing.
        private void ReadStderrLoop()
        {
            try
            {
                using (FileStream stream = new FileStream(new Microsoft.Win32.SafeHandles.SafeFileHandle(stderrRead, false), FileAccess.Read))
                using (StreamReader reader = new StreamReader(stream, Encoding.UTF8))
                using (StreamWriter log = new StreamWriter(stderrPath, false, new UTF8Encoding(false)))
                {
                    string line;
                    while (!stopReading && (line = reader.ReadLine()) != null)
                    {
                        double hostMs = NowMs();
                        lock (traceLock)
                        {
                            TraceEntry entry = new TraceEntry();
                            entry.HostMs = hostMs;
                            entry.Line = line;
                            trace.Add(entry);
                        }
                        log.WriteLine(line);
                        log.Flush();
                    }
                }
            }
            catch (Exception)
            {
                // Pipe close during shutdown is expected; callers rely on exit state.
            }
        }

        // Keeps stdout separate from trace parsing while still avoiding pipe stalls.
        private void ReadStdoutLoop()
        {
            try
            {
                using (FileStream stream = new FileStream(new Microsoft.Win32.SafeHandles.SafeFileHandle(stdoutRead, false), FileAccess.Read))
                using (StreamReader reader = new StreamReader(stream, Encoding.UTF8))
                using (StreamWriter log = new StreamWriter(stdoutPath, false, new UTF8Encoding(false)))
                {
                    string line;
                    while (!stopReading && (line = reader.ReadLine()) != null)
                    {
                        log.WriteLine(line);
                        log.Flush();
                    }
                }
            }
            catch (Exception)
            {
            }
        }

        public int ProcessId { get { return pid; } }
        public IntPtr Hwnd { get { return hwnd; } }
        public double LaunchMs { get { return launchMs; } }
        public double WindowObservedMs { get { return windowObservedMs; } }
        public string DesktopName { get { return desktopName; } }
        public string StderrPath { get { return stderrPath; } }
        public string StdoutPath { get { return stdoutPath; } }

        // Enumerates only the private desktop so unrelated user windows are never
        // observed, touched, or exposed in benchmark evidence.
        public BenchWindow[] EnumWindows()
        {
            List<BenchWindow> list = new List<BenchWindow>();
            EnumDesktopWindows(desk, delegate(IntPtr w, IntPtr l)
            {
                uint wp;
                GetWindowThreadProcessId(w, out wp);
                if ((int)wp == pid)
                {
                    BenchWindow info = DescribeWindow(w);
                    list.Add(info);
                }
                return true;
            }, IntPtr.Zero);
            return list.ToArray();
        }

        // Builds content-free window metadata for readiness detection and logging.
        private BenchWindow DescribeWindow(IntPtr w)
        {
            BenchWindow info = new BenchWindow();
            info.Hwnd = w;
            info.Pid = pid;
            StringBuilder cls = new StringBuilder(256);
            GetClassNameW(w, cls, cls.Capacity);
            info.ClassName = cls.ToString();
            StringBuilder title = new StringBuilder(512);
            GetWindowTextW(w, title, title.Capacity);
            info.Title = title.ToString();
            info.Visible = IsWindowVisible(w);
            RECT r;
            GetWindowRect(w, out r);
            info.Left = r.Left;
            info.Top = r.Top;
            info.Right = r.Right;
            info.Bottom = r.Bottom;
            RECT c;
            GetClientRect(w, out c);
            info.ClientWidth = c.Right - c.Left;
            info.ClientHeight = c.Bottom - c.Top;
            POINT origin = new POINT();
            origin.X = 0;
            origin.Y = 0;
            ClientToScreen(w, ref origin);
            info.ClientScreenX = origin.X;
            info.ClientScreenY = origin.Y;
            info.Dpi = (int)GetDpiForWindow(w);
            info.IsMain = info.Visible && info.ClientWidth > 200 && info.ClientHeight > 100;
            return info;
        }

        // Polls every millisecond to measure process-to-top-level-window latency
        // without adding PowerShell sleep granularity.
        public BenchWindow WaitForWindow(int timeoutMs, bool visibleOnly)
        {
            double deadline = NowMs() + timeoutMs;
            while (NowMs() < deadline)
            {
                BenchWindow[] windows = EnumWindows();
                BenchWindow best = null;
                foreach (BenchWindow w in windows)
                {
                    if (visibleOnly && !w.Visible) continue;
                    if (best == null || (w.ClientWidth * w.ClientHeight) > (best.ClientWidth * best.ClientHeight))
                    {
                        best = w;
                    }
                }
                if (best != null && best.Visible && best.ClientWidth > 200 && best.ClientHeight > 100)
                {
                    hwnd = best.Hwnd;
                    windowObservedMs = NowMs();
                    return best;
                }
                Thread.Sleep(1);
            }
            return null;
        }

        // Re-selects the largest visible top-level window after startup swaps
        // the placeholder Workbench window for the document window.
        public BenchWindow SelectMainWindow()
        {
            BenchWindow best = null;
            foreach (BenchWindow w in EnumWindows())
            {
                if (!w.Visible || w.ClientWidth <= 200 || w.ClientHeight <= 100) continue;
                if (best == null || (w.ClientWidth * w.ClientHeight) > (best.ClientWidth * best.ClientHeight))
                {
                    best = w;
                }
            }
            if (best != null)
            {
                hwnd = best.Hwnd;
            }
            return best;
        }

        // Re-reads the current HWND metadata after resize or DPI changes.
        public BenchWindow GetWindow()
        {
            if (hwnd == IntPtr.Zero) return null;
            return DescribeWindow(hwnd);
        }

        // Resizes without activation or z-order changes; the app receives WM_SIZE
        // as it would from a user drag, while the user's foreground stays untouched.
        public bool Resize(int x, int y, int width, int height)
        {
            return SetWindowPos(hwnd, IntPtr.Zero, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        }

        // Posts a WM_CHAR code unit for ordinary text input. UTF-16 surrogate pairs
        // are posted by PostText as two ordered messages, matching Win32 WM_CHAR.
        public double PostChar(int codeUnit)
        {
            double sent = NowMs();
            PostMessageW(hwnd, WM_CHAR, (IntPtr)(codeUnit & 0xFFFF), (IntPtr)1);
            return sent;
        }

        public double PostText(string text)
        {
            double sent = NowMs();
            foreach (char c in text)
            {
                PostMessageW(hwnd, WM_CHAR, (IntPtr)c, (IntPtr)1);
            }
            return sent;
        }

        // Posts a virtual-key down/up pair. Modifier state still comes from the
        // input desktop (GetKeyState), so Ctrl/Alt shortcuts are deliberately not
        // synthesized here and are reported as a boundary instead.
        public double PostKeyTap(int vk, int scanCode)
        {
            double sent = NowMs();
            IntPtr downL = (IntPtr)(1 | ((scanCode & 0xFF) << 16));
            IntPtr upL = (IntPtr)(unchecked((int)(0xC0000001u | ((uint)(scanCode & 0xFF) << 16))));
            PostMessageW(hwnd, WM_KEYDOWN, (IntPtr)vk, downL);
            PostMessageW(hwnd, WM_KEYUP, (IntPtr)vk, upL);
            return sent;
        }

        // Posts mouse events with client coordinates; button flags ensure GPUI
        // sees a genuine drag when moves include the left button bit.
        public bool PostMouseMove(int x, int y, int buttons)
        {
            return PostMessageW(hwnd, WM_MOUSEMOVE, (IntPtr)buttons, MakeLParam(x, y));
        }

        public bool PostMouseButton(bool left, bool down, int x, int y)
        {
            uint msg;
            int flags = down ? (left ? 1 : 2) : 0;
            if (left)
            {
                msg = down ? WM_LBUTTONDOWN : WM_LBUTTONUP;
            }
            else
            {
                msg = down ? WM_RBUTTONDOWN : WM_RBUTTONUP;
            }
            return PostMessageW(hwnd, msg, (IntPtr)flags, MakeLParam(x, y));
        }

        public bool PostClick(int x, int y, bool left)
        {
            PostMouseMove(x, y, 0);
            PostMouseButton(left, true, x, y);
            PostMouseButton(left, false, x, y);
            return true;
        }

        // WM_MOUSEWHEEL uses screen coordinates in lParam, matching Win32 docs;
        // the signed wheel delta is packed into the high word of wParam.
        public bool PostWheel(int clientX, int clientY, int delta)
        {
            POINT point = new POINT();
            point.X = clientX;
            point.Y = clientY;
            ClientToScreen(hwnd, ref point);
            uint wp = unchecked((uint)((delta & 0xFFFF) << 16));
            return PostMessageW(hwnd, WM_MOUSEWHEEL, (IntPtr)(int)wp, MakeLParam(point.X, point.Y));
        }

        // IME probe entry points; callers must label these as synthetic message
        // probes unless driven by a real active input desktop IME.
        public bool PostImeStart()
        {
            return PostMessageW(hwnd, WM_IME_STARTCOMPOSITION, IntPtr.Zero, IntPtr.Zero);
        }

        public bool PostImeComposition(int flags, int charCode)
        {
            return PostMessageW(hwnd, WM_IME_COMPOSITION, (IntPtr)charCode, (IntPtr)flags);
        }

        public bool PostImeEnd()
        {
            return PostMessageW(hwnd, WM_IME_ENDCOMPOSITION, IntPtr.Zero, IntPtr.Zero);
        }

        private static IntPtr MakeLParam(int x, int y)
        {
            int value = (y << 16) | (x & 0xFFFF);
            return (IntPtr)value;
        }

        // Returns a snapshot of trace lines with host receipt timestamps; the host
        // timestamp includes queue and paint-to-write time, not OS frame present.
        public TraceEntry[] GetTrace()
        {
            lock (traceLock)
            {
                return trace.ToArray();
            }
        }

        // Returns only newly arrived trace lines so per-keystroke waits do not
        // copy the entire accumulated log on every poll.
        public TraceEntry[] GetTraceSince(int start)
        {
            lock (traceLock)
            {
                if (start < 0) start = 0;
                if (start >= trace.Count) return new TraceEntry[0];
                return trace.GetRange(start, trace.Count - start).ToArray();
            }
        }

        public int TraceCount
        {
            get
            {
                lock (traceLock) { return trace.Count; }
            }
        }

        // Reads live process resource counters without sending any input.
        public ProcessMetrics GetMetrics()
        {
            ProcessMetrics metrics = new ProcessMetrics();
            metrics.TimestampMs = NowMs();
            try
            {
                Process process = Process.GetProcessById(pid);
                process.Refresh();
                metrics.Alive = !process.HasExited;
                metrics.WorkingSetBytes = process.WorkingSet64;
                metrics.PrivateBytes = process.PrivateMemorySize64;
                metrics.HandleCount = process.HandleCount;
                metrics.ThreadCount = process.Threads.Count;
                metrics.CpuTotalSeconds = process.TotalProcessorTime.TotalSeconds;
            }
            catch (Exception)
            {
                metrics.Alive = false;
            }
            return metrics;
        }

        public bool IsExited
        {
            get
            {
                if (processHandle == IntPtr.Zero) return true;
                return WaitForSingleObject(processHandle, 0) == 0;
            }
        }

        public bool WaitForExit(int timeoutMs)
        {
            if (processHandle == IntPtr.Zero) return true;
            return WaitForSingleObject(processHandle, (uint)timeoutMs) == 0;
        }

        // Posts WM_CLOSE without waiting so the caller can handle an unsaved
        // confirmation dialog through real accessibility actions.
        public bool RequestClose()
        {
            return PostMessageW(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
        }

        // Requests normal window close first, matching a user close so pending
        // saves/flushes can finish; only kills this private child on timeout.
        public bool CloseGracefully(int timeoutMs)
        {
            if (!IsExited && hwnd != IntPtr.Zero)
            {
                PostMessageW(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
            }
            if (WaitForExit(timeoutMs)) return true;
            if (processHandle != IntPtr.Zero)
            {
                TerminateProcess(processHandle, 1);
                WaitForExit(2000);
            }
            return false;
        }

        // Releases process, pipe, thread, and private desktop resources; never
        // closes the caller's window station or switches desktops.
        public void Dispose()
        {
            if (disposed) return;
            disposed = true;
            if (!IsExited && processHandle != IntPtr.Zero)
            {
                TerminateProcess(processHandle, 1);
                WaitForExit(2000);
            }
            stopReading = true;
            try { if (stderrThread != null) stderrThread.Join(1000); } catch (Exception) { }
            try { if (stdoutThread != null) stdoutThread.Join(1000); } catch (Exception) { }
            if (processHandle != IntPtr.Zero) CloseHandle(processHandle);
            if (threadHandle != IntPtr.Zero) CloseHandle(threadHandle);
            if (stdoutRead != IntPtr.Zero) CloseHandle(stdoutRead);
            if (stderrRead != IntPtr.Zero) CloseHandle(stderrRead);
            stdoutRead = IntPtr.Zero;
            stderrRead = IntPtr.Zero;
            if (desk != IntPtr.Zero) CloseDesktop(desk);
            processHandle = IntPtr.Zero;
            threadHandle = IntPtr.Zero;
            desk = IntPtr.Zero;
        }
    }
}
