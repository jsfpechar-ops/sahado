# Intentionally Skipped / No-Action Audit Items

`sahado` is a local POS appliance built for **2 shops**. The following items from
the Enterprise Go/No-Go audit report are intentionally **not implemented** to keep
operations simple and avoid unnecessary complexity or recurring costs:

| Audit ID | Item | Why no action |
|---|---|---|
| **P1-8** | Mandatory Authenticode release signing | Local app for 2 shops. Paying for and managing a Windows code-signing certificate adds cost and complexity without practical benefit here. Releases are verified via `SHA256SUMS` published with each GitHub Release. |
| **P1-9** | Publisher certificate thumbprint pinning & renewal rotation | Not applicable while releases are unsigned. |
| **P2-20** | Operator login / PIN & per-cashier audit log | Small 2-shop setup; keeps the cashier UI fast and minimal. Revisit only if rolling out to a multi-cashier chain. |
| **P3** | OTA updates bundling `watchdog.ps1` and EET CA certificates | Auto-updates replace `pos.exe` only. EET CA certificates are valid until 2030, and script updates can be applied manually if ever needed. |
