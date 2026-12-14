# Deletes the generic credentials of a dev instance ("czlmail-<instance>:..." targets) that a smoke run left
# behind (AI key, passwords of a run that failed before signing out). Never touches the release "czlmail:" entries.
# Kept ASCII-only: Windows PowerShell 5.1 reads BOM-less scripts in the ANSI code page.
param([Parameter(Mandatory = $true)][string]$instance)
if ($instance -eq "" -or $instance -match '[:*]') { throw "bad instance name" }
Add-Type @"
using System; using System.Runtime.InteropServices;
public class Cred {
  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern bool CredEnumerate(string filter, int flags, out int count, out IntPtr creds);
  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern bool CredDelete(string target, int type, int flags);
  [DllImport("advapi32.dll")] public static extern void CredFree(IntPtr p);
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  public struct CREDENTIAL {
    public int Flags; public int Type; public string TargetName; public string Comment;
    public long LastWritten; public int CredentialBlobSize; public IntPtr CredentialBlob; public int Persist;
    public int AttributeCount; public IntPtr Attributes; public string TargetAlias; public string UserName;
  }
}
"@
$count = 0; $ptr = [IntPtr]::Zero
if (-not [Cred]::CredEnumerate("czlmail-${instance}:*", 0, [ref]$count, [ref]$ptr)) { return }
$targets = @()
for ($i = 0; $i -lt $count; $i++) {
  $p = [Runtime.InteropServices.Marshal]::ReadIntPtr($ptr, $i * [IntPtr]::Size)
  $c = [Runtime.InteropServices.Marshal]::PtrToStructure($p, [type][Cred+CREDENTIAL])
  $targets += ,@($c.TargetName, $c.Type)
}
[Cred]::CredFree($ptr)
foreach ($t in $targets) {
  if ($t[0].StartsWith("czlmail-${instance}:")) { [void][Cred]::CredDelete($t[0], $t[1], 0); "deleted $($t[0])" }
}
