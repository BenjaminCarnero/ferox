# Arranca un programa en un escritorio de Windows aparte, que no se ve ni quita el foco, y espera a
# que termine. Escribe su número de proceso.
param([string]$Programa, [int]$Segundos = 60)
Add-Type @'
using System; using System.ComponentModel; using System.Runtime.InteropServices;
public static class Oculto {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct SI { public int cb; public string r, desk, title; public int x, y, xs, ys, xc, yc, fill, flags; public short show, cb2; public IntPtr r2, i, o, e; }
  [StructLayout(LayoutKind.Sequential)] struct PI { public IntPtr p, t; public int pid, tid; }
  [DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateDesktopW(string n, IntPtr d, IntPtr m, int f, uint a, IntPtr s);
  [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string a, string c, IntPtr p, IntPtr t, bool h, uint f, IntPtr e, string d, ref SI s, out PI i);
  static IntPtr desk; // abierto mientras viva este proceso
  public static int Start(string program, string name) {
    desk = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, 0x10000000, IntPtr.Zero);
    if (desk == IntPtr.Zero) throw new Win32Exception();
    var s = new SI { desk = "winsta0\\" + name }; s.cb = Marshal.SizeOf(s); PI i;
    if (!CreateProcessW(null, "\"" + program + "\"", IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero, null, ref s, out i)) throw new Win32Exception();
    return i.pid;
  }
}
'@
$ErrorActionPreference = 'Stop'
# En GitHub todo corre como administrador: WebView2 se abre entonces en el escritorio normal y no
# encuentra una ventana que esté en otro. Allí no hay nadie a quien molestar.
$escritorio = if ($env:GITHUB_ACTIONS) { 'default' } else { 'ferox-prueba' }
$id = [Oculto]::Start($Programa, $escritorio)
[Console]::Out.WriteLine($id); [Console]::Out.Flush()
$p = Get-Process -Id $id -ErrorAction SilentlyContinue
if ($p -and -not $p.WaitForExit($Segundos * 1000)) { $p.Kill() }
