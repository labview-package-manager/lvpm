Feature: linkfix leaves a file LabVIEW saved source-only as it is (#143)

  linkfix makes a VI that embeds its compiled code source-only. A file
  LabVIEW already flagged "separate compiled code" needs nothing: LabVIEW 2012
  to 2020 keep the compiled blocks in most source-only typedefs, and stripping
  them crashed LabVIEW 2026 on DQMH's CML project template. The typedefs are
  in tests/fixtures/source-only, saved by hand. None of this needs LabVIEW.

  Background:
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages

  Scenario: a typedef LabVIEW 2026 saved source-only keeps its bytes
    Given a tree holding the typedef fixture "Typedef_ClusterWithEnum_SeparateCompiledCode.ctl" in "tree/vi.lib"
    When I run "lvpm linkfix --tree <WORK>/tree"
    Then the exit code is 0
    And "tree/vi.lib/Typedef_ClusterWithEnum_SeparateCompiledCode.ctl" is byte-identical to its fixture

  Scenario: a typedef LabVIEW 2020 saved source-only keeps its bytes
    Given a tree holding the typedef fixture "Typedef_ClusterWithEnum_SeparateCompiledCode_LV2020.ctl" in "tree/vi.lib"
    When I run "lvpm linkfix --tree <WORK>/tree"
    Then the exit code is 0
    And "tree/vi.lib/Typedef_ClusterWithEnum_SeparateCompiledCode_LV2020.ctl" is byte-identical to its fixture

  Scenario: a typedef saved source-only with its compiled code is not stripped
    Given a tree holding the typedef fixture "Typedef_ClusterWithEnum_SeparateCompiledCode_LV2020.ctl" with a VICD block in "tree/vi.lib", as LabVIEW 2012 to 2020 save it
    When I run "lvpm linkfix --tree <WORK>/tree"
    Then the exit code is 0
    And the command's output matches "compiled code separated 0"
    And "tree/vi.lib/Typedef_ClusterWithEnum_SeparateCompiledCode_LV2020.ctl" is byte-identical to what the tree held

  Scenario: a typedef with its compiled code embedded is still separated
    Given a tree holding the typedef fixture "Typedef_ClusterWithEnum_IncludesCompiledCode.ctl" in "tree/vi.lib"
    When I run "lvpm linkfix --tree <WORK>/tree"
    Then the exit code is 0
    And the command's output matches "compiled code separated 1"
    And "tree/vi.lib/Typedef_ClusterWithEnum_IncludesCompiledCode.ctl" has the flag and the blocks of "Typedef_ClusterWithEnum_SeparateCompiledCode.ctl"
