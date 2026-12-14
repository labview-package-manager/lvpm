Feature: A venv overlays LabVIEW with its own packages (#57)

  Upstream's e2e suite (e2e/src/local.rs) checks these in a venv inside NI's
  LabVIEW image. The vipm.toml scenario runs on an empty stand-in
  installation, so on every cargo test. The @labview ones start a headless
  LabVIEW on the sandbox's venv and never touch the installation. They name
  the package (install lvpm_linux_test --no-project) where e2e's venv_install
  installs a project's declared one: the relink and the ini they check are
  the same. The two that run `lvpm launch` do not set CI mode: it turns multiple
  instances off, and the harness's own LabVIEW is already open, so the launch
  would be handed to it. They only need LabVIEW headless.

  Scenario: a venv bound to vipm.toml keeps what vipm.toml declares
    Given a stand-in LabVIEW 2099
    And these local packages, each placing fixture.txt in its own vi.lib folder:
      | name             | requires              |
      | lvpm_e2e_root    | lvpm_e2e_private>=1.0 |
      | lvpm_e2e_private | lvpm_e2e_shared       |
      | lvpm_e2e_shared  |                       |
    And a vipm.toml for LabVIEW 2099 declaring "lvpm_e2e_private"
    And "lvpm venv create --manifest vipm.toml" has succeeded
    And "lvpm install lvpm_e2e_root --no-relink --no-project" has succeeded
    When I run "lvpm uninstall lvpm_e2e_root --with-deps --no-project"
    Then the exit code is 0
    And stderr says "keeping lvpm_e2e_private: declared in vipm.toml"
    And stderr says "keeping lvpm_e2e_shared: required by a package declared in vipm.toml"
    And the venv has install records for exactly lvpm_e2e_private, lvpm_e2e_shared

  @labview
  Scenario: an install that relinks in the venv's LabVIEW leaves the venv's packages mounted in its ini
    Given a venv for LabVIEW 2026, the e2e caller package and its caller VI in caller/caller.vi
    And CI mode is on
    When I run "lvpm install lvpm_linux_test --relink --no-project"
    Then the exit code is 0
    And the venv holds "lvpm_linux_test/vi.lib/lvpm_linux_test/E2E Call VI.vi"
    And the venv holds "lvpm_linux_test/lvaddoninfo.json"
    And the venv has install records for exactly lvpm_linux_test
    And the venv has no .lvpm folder
    And the venv's labview.ini mounts its packages folder

  @labview
  Scenario: a LabVIEW launched on the venv straight after an install answers on the venv's VI Server port
    Given a venv for LabVIEW 2026, the e2e caller package and its caller VI in caller/caller.vi
    And LabVIEW is headless and CI mode is off
    And "lvpm install lvpm_linux_test --relink --no-project" has succeeded
    When I run "lvpm launch"
    Then the exit code is 0
    And the venv's VI Server port answers within two minutes

  @labview
  Scenario: a caller linked into <vilib> runs on the venv's LabVIEW, which finds the subVI in the venv
    Given a venv for LabVIEW 2026, the e2e caller package and its caller VI in caller/caller.vi
    And LabVIEW is headless and CI mode is off
    And "lvpm install lvpm_linux_test --relink --no-project" has succeeded
    And "lvpm launch" has succeeded
    And the venv's LabVIEW opens LabVIEW's General Error Handler.vi within a minute
    When I run "lvpm vi-run <WORK>/caller/caller.vi --timeout 60"
    Then the exit code is 0
    And the command's output does not match "error 1003"
