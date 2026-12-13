# Source-only fixtures

One typedef (a cluster holding an enum), saved by hand on 2026-12-06:

| File | Saved in | "Separate compiled code" | Compiled blocks |
|---|---|---|---|
| `Typedef_ClusterWithEnum_IncludesCompiledCode.ctl` | 2026 | off | `VICD DFDS TM80 LIds CCST GCPR GCDI` |
| `Typedef_ClusterWithEnum_SeparateCompiledCode.ctl` | 2026 | on | none |
| `Typedef_ClusterWithEnum_SeparateCompiledCode_LV2020.ctl` | 2020, by Save for Previous from 2026 | on | `DFDS TM80 LIds CCST GCPR GCDI` |

"On" means the `LVSR` flag and the `NI.LV.All.SourceOnly` tag are both set.

LabVIEW 2026 drops the compiled blocks from a source-only typedef; 2020 keeps
them. Packages agree: 970 of 976 flagged `.ctl` saved in LabVIEW 2012 to 2020,
in 51 cached packages, still carry them (with `VICD`, which this Save for
Previous copy lacks). linkfix therefore separates only files that are not
flagged, and leaves a flagged file as LabVIEW saved it.
