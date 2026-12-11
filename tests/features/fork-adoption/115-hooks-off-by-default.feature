Feature: hooks are off by default everywhere and a package opts in in the root manifest (labview-package-manager/lvpm#115)

  A venv, a global installation and a headless one follow one policy: no hook
  runs unless the root lvpm.toml says hooks = "run" for the package (or, with
  no project, the user config's hooks.run lists it), or the command says
  --hooks. A venv runs PostInstall only, in the venv's own LabVIEW.

  These scenarios use a stand-in LabVIEW with no program to start, so they can
  tell that a hook was tried but not that it ran. The rest of the issue's
  scenarios are unit tests in crates/lvpm-core/src/ops/hook_policy.rs, against
  a fake installation:
  - a global or headless installation runs no hook by default:
    a_global_install_skips_a_post_install_hook_nobody_allowed_and_records_it,
    headless_without_hooks_skips_even_an_allowed_package_and_says_so_per_package
  - the root manifest opts a package in, in a venv, and only its PostInstall
    starts: the_root_manifest_allows_a_venv_package_and_only_its_post_install_runs
  - the root manifest opts a package in, globally:
    an_allowed_package_has_both_its_pre_and_post_install_hooks_started
  - a dependency's own hooks setting does not count:
    hooks_run_in_a_dependencys_own_manifest_allows_nothing
  - the user config opts in outside a project:
    with_no_project_the_config_allows_its_names_and_no_other
  - post_install reaches ran, after a hook ran or run-hooks reran it:
    a_hook_that_ran_is_no_longer_listed_and_the_others_stay (install.rs),
    a_failed_hook_marks_post_install_failed_and_one_that_ran_clears_the_record (ops/hooks.rs)
  - held-back hooks end with the hint and a count: the held-back-count scenario in
    99-output-regressions.feature

  Scenario: a venv install runs no hook by default and says how to run it
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hooked" that declares a PostInstall hook and requires ""
    When I run "lvpm install lvpm_hooked --no-project"
    Then the exit code is 0
    And the output has a line matching "^warning: lvpm_hooked: skipped install hook PostInstall"
    And the output has a line matching "^  run it now: +lvpm run-hooks lvpm_hooked$"
    And the output has no line matching "^running [0-9]+ post-install hook"

  Scenario: --hooks makes a venv install start the PostInstall hook
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hooked" that declares a PostInstall hook and requires ""
    When I run "lvpm install lvpm_hooked --no-project --hooks"
    Then the exit code is 0
    And the output has a line matching "^running 1 post-install hook\(s\)$"
    And the output has a line matching "^  lvpm_hooked \.\.\. "
    And the output has no line matching "skipped install hook"

  Scenario: a skipped PostInstall is recorded as pending
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hooked" that declares a PostInstall hook and requires ""
    When I run "lvpm install lvpm_hooked --no-project"
    Then the install record of "lvpm_hooked" says post_install "pending"

  Scenario: a PostInstall that was tried and did not run is recorded as failed
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hooked" that declares a PostInstall hook and requires ""
    When I run "lvpm install lvpm_hooked --no-project --hooks"
    Then the install record of "lvpm_hooked" says post_install "failed"

  Scenario: a PostInstall the project allows but that failed blocks launch and names its fix
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hooked" that declares a PostInstall hook and requires ""
    And lvpm.toml allows "lvpm_hooked" to run its hooks
    And "lvpm install lvpm_hooked" has succeeded
    When I run "lvpm launch"
    Then the exit code is 1
    And the output has a line matching "lvpm_hooked: its PostInstall hook failed \(run `lvpm run-hooks lvpm_hooked`\)"
    And the output has no line matching "lvpm sync"

  Scenario: a PostInstall nothing allows does not block launch
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hooked" that declares a PostInstall hook and requires ""
    And "lvpm install lvpm_hooked" has succeeded
    When I run "lvpm launch"
    Then the output has no line matching "PostInstall hook"
    And the output has no line matching "venv does not match"
