# Keeps a secret in Windows Credential Manager, as the Mac's Keychain does
# for mac-release.sh. Used by windows-release.sh for the update key's password.
#
#   windows-credential.ps1 get <name>      prints it; exits 1 when there is none
#   windows-credential.ps1 set <name>      saves what comes in on stdin
#   windows-credential.ps1 delete <name>   forgets it
#
# The secret goes in and out through stdin and stdout, never the command line,
# where other programs could read it. It is kept for this Windows user only
# (Control Panel > Credential Manager > Windows Credentials, "Generic").
param(
  [Parameter(Mandatory)][ValidateSet("get", "set", "delete")][string]$Action,
  [Parameter(Mandatory)][string]$Name
)
$ErrorActionPreference = "Stop"

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class TildeCredential {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct CREDENTIAL {
    public int Flags;
    public int Type;
    public string TargetName;
    public string Comment;
    public long LastWritten;
    public int CredentialBlobSize;
    public IntPtr CredentialBlob;
    public int Persist;
    public int AttributeCount;
    public IntPtr Attributes;
    public string TargetAlias;
    public string UserName;
  }

  const int GENERIC = 1;
  const int PERSIST_LOCAL_MACHINE = 2;

  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool CredReadW(string target, int type, int flags, out IntPtr credential);
  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool CredWriteW(ref CREDENTIAL credential, int flags);
  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool CredDeleteW(string target, int type, int flags);
  [DllImport("advapi32.dll")]
  static extern void CredFree(IntPtr buffer);

  public static string Get(string name) {
    IntPtr p;
    if (!CredReadW(name, GENERIC, 0, out p)) return null;
    try {
      var c = (CREDENTIAL)Marshal.PtrToStructure(p, typeof(CREDENTIAL));
      var bytes = new byte[c.CredentialBlobSize];
      Marshal.Copy(c.CredentialBlob, bytes, 0, bytes.Length);
      return Encoding.UTF8.GetString(bytes);
    } finally {
      CredFree(p);
    }
  }

  public static void Set(string name, string secret) {
    var bytes = Encoding.UTF8.GetBytes(secret);
    var blob = Marshal.AllocHGlobal(bytes.Length);
    try {
      Marshal.Copy(bytes, 0, blob, bytes.Length);
      var c = new CREDENTIAL {
        Type = GENERIC,
        TargetName = name,
        CredentialBlobSize = bytes.Length,
        CredentialBlob = blob,
        Persist = PERSIST_LOCAL_MACHINE,
        UserName = Environment.UserName,
      };
      if (!CredWriteW(ref c, 0)) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
    } finally {
      Marshal.FreeHGlobal(blob);
    }
  }

  public static bool Delete(string name) {
    return CredDeleteW(name, GENERIC, 0);
  }
}
'@

switch ($Action) {
  "get" {
    $secret = [TildeCredential]::Get($Name)
    if ($null -eq $secret) { exit 1 }
    [Console]::Out.Write($secret)
  }
  "set" {
    $secret = [Console]::In.ReadToEnd().TrimEnd("`r", "`n")
    if (-not $secret) { [Console]::Error.WriteLine("windows-credential: nothing to save."); exit 2 }
    [TildeCredential]::Set($Name, $secret)
  }
  "delete" {
    if (-not [TildeCredential]::Delete($Name)) { exit 1 }
  }
}
