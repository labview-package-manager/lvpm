Feature: GitLab as a source of packages and indexes (#171)
  A dependency with a gitlab line comes from that project's releases, and a
  gitlab: source is an index in a GitLab project. A release's package files
  are its asset links, never files dropped into its description. A token goes
  to its own GitLab host and nowhere else.

  In these scenarios <gitlab> is the fake GitLab, http://127.0.0.1:<port>, and
  <other gitlab> is the same server named http://localhost:<port>: a second host.

  # ---- dependencies ----

  Scenario: a dependency comes from a GitLab project's releases
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "VIPM Package (.vip)"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version ">=2.0"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "acme_motion" at version "2.1.0"
    And lvpm.lock has gitlab "<gitlab>/acme/lv/motion" for "acme_motion" in [inputs.gitlab]
    And stderr names "listing releases of <gitlab>/acme/lv/motion"

  Scenario: a file of the generic package registry is a release file
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with the generic package file "acme_motion-2.1.0.vip" labelled "PPL"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "acme_motion" at version "2.1.0"

  Scenario: a release permalink is a release file
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with the permalink "/acme_motion-2.1.0.vip" to a generic package file
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "acme_motion" at version "2.1.0"

  Scenario: an upload is downloaded through the API
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "VIPM Package (.vip)"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then the command succeeds
    And the GitLab fake received a request for "/api/v4/projects/<id of acme/lv/motion>/uploads/" ending in "/acme_motion-2.1.0.vip"
    And the GitLab fake received no request starting with "/-/project/"

  Scenario: a link under the project's old path still counts
    Given the GitLab project "acme/lv/motion" was moved from "acme/motion"
    And the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" linked under "acme/motion"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "acme_motion" at version "2.1.0"

  Scenario: a file in the release description is not a release file
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "VIPM Package (.vip)"
    And the GitLab project "acme/lv/motion" has release "v2.2.0" whose description links "/uploads/0123/acme_motion-2.2.0.vip" and that has no links
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "acme_motion" at version "2.1.0"

  Scenario: an upcoming release is never picked
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab project "acme/lv/motion" has upcoming release "v3.0.0" with an upload "acme_motion-3.0.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "acme_motion" at version "2.1.0"

  Scenario: a link to another host is not a release file
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with a link to "<other gitlab>/files/acme_motion-2.1.0.vip"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then the command fails naming "acme_motion (<gitlab>/acme/lv/motion)" and "links to other hosts are not read"
    And the GitLab fake received no request on host "<other gitlab>"
    And no lvpm.lock is written

  Scenario: a project with no matching release file is named
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "other_pkg-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then the command fails naming "acme_motion (<gitlab>/acme/lv/motion)" and "acme_motion-<version>.lvpkg"
    And no lvpm.lock is written

  Scenario: a GitLab dependency is never looked up in [sources]
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And the [sources] feed also lists "acme_motion" 9.0
    When I run "lvpm lock"
    Then lvpm.lock takes "acme_motion" at version "2.1.0"

  Scenario: a changed project makes the lock stale
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*" and a current lvpm.lock
    When I change the gitlab of "acme_motion" to "<gitlab>/acme/lv/motion-fork"
    And I run "lvpm lock --check"
    Then the command fails naming "lvpm.lock is out of date"

  Scenario: sync installs a locked GitLab package without calling GitLab
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*" and a current lvpm.lock
    And the GitLab fake is stopped
    When I run "lvpm sync --prefix dest"
    Then the command succeeds
    And "acme_motion" 2.1.0 is installed in dest

  # ---- the manifest ----

  Scenario Outline: a gitlab line is refused when it is not one project
    Given a project whose lvpm.toml has the dependency line <line>
    When I run "lvpm lock"
    Then the command fails naming <named>
    And no lvpm.lock is written

    Examples:
      | line                                                                      | named                                                                  |
      | pkg = { gitlab = "acme/motion", github = "acme/motion", version = "*" }   | "pkg" and "github and gitlab"                                          |
      | pkg = { gitlab = "acme/motion", index = "internal", version = "*" }       | "pkg" and "gitlab and index"                                           |
      | pkg = { gitlab = "motion", version = "*" }                                | "pkg", "motion" and "is not a GitLab project"                          |
      | pkg = { gitlab = "acme//motion", version = "*" }                          | "pkg", "acme//motion" and "is not a GitLab project"                    |
      | pkg = { gitlab = "acme/../motion", version = "*" }                        | "pkg", "acme/../motion" and "is not a GitLab project"                  |
      | pkg = { gitlab = "http://gitlab.example.com/lv/daq", version = "*" }      | "pkg", "http://gitlab.example.com/lv/daq" and "https"                  |
      | pkg = { gitlab = "https://u:p@gitlab.example.com/lv/daq", version = "*" } | "pkg" and "credentials do not belong in lvpm.toml"                     |
      | pkg = { gitlab = "https://gitlab.example.com/lv/daq?x=1", version = "*" } | "pkg", "https://gitlab.example.com/lv/daq?x=1" and "is not a GitLab project" |

  # ---- tokens ----

  Scenario: the token goes to its own host and nowhere else
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab project "lv/daq" has release "v1.0.0" with an upload "acme_daq-1.0.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and "acme_daq" with gitlab "<other gitlab>/lv/daq"
    And GITLAB_TOKEN is the fake's token and GITLAB_HOST names <gitlab>
    When I run "lvpm lock"
    Then the command succeeds
    And every request the GitLab fake received on host "<gitlab>" carried the token as "Authorization: Bearer"
    And no request the GitLab fake received on host "<other gitlab>" carried a token
    And neither the output, lvpm.lock nor the cache holds the token

  Scenario: in GitLab CI the job token is used for the CI's own instance
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And CI_JOB_TOKEN is the fake's job token and CI_SERVER_HOST and CI_SERVER_PORT name <gitlab>
    When I run "lvpm lock"
    Then the command succeeds
    And every request the GitLab fake received on host "<gitlab>" carried the job token as "JOB-TOKEN"

  Scenario: the job token does not follow a download to object storage on another host
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab fake sends downloads to object storage on <other gitlab>
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And CI_JOB_TOKEN is the fake's job token and CI_SERVER_HOST and CI_SERVER_PORT name <gitlab>
    When I run "lvpm lock"
    Then the command succeeds
    And no request the GitLab fake received on host "<other gitlab>" carried a token

  Scenario: GITLAB_TOKEN does not follow a download to object storage on another host
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab fake sends downloads to object storage on <other gitlab>
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And GITLAB_TOKEN is the fake's token and GITLAB_HOST names <gitlab>
    When I run "lvpm lock"
    Then the command succeeds
    And no request the GitLab fake received on host "<other gitlab>" carried a token

  Scenario: glab's token is used when no variable is set
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And a fake glab that has the fake's token for <gitlab>
    When I run "lvpm lock"
    Then the command succeeds
    And every request the GitLab fake received on host "<gitlab>" carried the token as "Authorization: Bearer"

  Scenario: a private project without a token says how to authenticate
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    When I run "lvpm lock"
    Then the command fails naming "acme_motion (<gitlab>/acme/lv/motion)", "GITLAB_TOKEN" and "glab auth login"

  Scenario: a used-up rate limit fails at once
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And the GitLab fake has no requests left until "2099-01-01T00:00:00Z"
    When I run "lvpm lock"
    Then the command fails naming "acme_motion (<gitlab>/acme/lv/motion)", "rate limit" and "2099-01-01T00:00:00Z"

  # ---- policy ----

  Scenario: a GitLab package is refused when a signature is required
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And a project depending on "acme_motion" with gitlab "<gitlab>/acme/lv/motion" and version "*"
    And the manifest has [policy] require-signature = true
    When I run "lvpm lock"
    Then the command fails naming "acme_motion 2.1.0 from <gitlab>/acme/lv/motion" and "GitLab releases have no attestation lvpm can check"
    And no lvpm.lock is written

  # ---- a gitlab: index ----

  Scenario: a gitlab: source is an index
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab index "acme/lv/package-index" lists that file of "acme_motion" 2.1.0, published by "acme/lv/motion"
    And a project with company = "gitlab:<gitlab>/acme/lv/package-index" in [sources] and "acme_motion" ">=2.0" as a plain dependency
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "acme_motion" at version "2.1.0"
    And lvpm.lock has the SHA-256 of the GitLab file "acme_motion-2.1.0.vip"
    And the GitLab fake read no file of "acme/lv/package-index" but "packages/acme_motion.toml"

  Scenario: lvpm info shows a package a gitlab: index lists
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab index "acme/lv/package-index" lists that file of "acme_motion" 2.1.0, published by "acme/lv/motion"
    And a project with company = "gitlab:<gitlab>/acme/lv/package-index" in [sources] and "acme_motion" ">=2.0" as a plain dependency
    When I run "lvpm info acme_motion"
    Then the command succeeds
    And stdout mentions "acme_motion" and "2.1.0"

  Scenario: a private index's file is downloaded with the publisher host's token
    Given the GitLab project "acme/lv/motion" is private and has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab project "acme/lv/package-index" is private
    And the GitLab index "acme/lv/package-index" lists that file of "acme_motion" 2.1.0, published by "acme/lv/motion"
    And a project with company = "gitlab:<gitlab>/acme/lv/package-index" in [sources] and "acme_motion" ">=2.0" as a plain dependency
    And GITLAB_TOKEN is the fake's token and GITLAB_HOST names <gitlab>
    When I run "lvpm lock"
    Then the command succeeds
    And every request the GitLab fake received on host "<gitlab>" carried the token as "Authorization: Bearer"

  Scenario: an index entry whose url is not a release file of its publisher is refused
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab project "evil/fork" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab index "acme/lv/package-index" lists the file of "evil/fork" as "acme_motion" 2.1.0, published by "acme/lv/motion"
    And a project with company = "gitlab:<gitlab>/acme/lv/package-index" in [sources] and "acme_motion" ">=2.0" as a plain dependency
    When I run "lvpm lock"
    Then the command fails naming "acme_motion", "2.1.0", "gitlab-index:<gitlab>/acme/lv/package-index" and "acme/lv/motion"
    And the GitLab fake received no request for a file of "evil/fork"

  Scenario: a file whose hash is not the index's is refused
    Given the GitLab project "acme/lv/motion" has release "v2.1.0" with an upload "acme_motion-2.1.0.vip" labelled "pkg"
    And the GitLab index "acme/lv/package-index" lists that file of "acme_motion" 2.1.0 with another sha256, published by "acme/lv/motion"
    And a project with company = "gitlab:<gitlab>/acme/lv/package-index" in [sources] and "acme_motion" ">=2.0" as a plain dependency
    When I run "lvpm lock"
    Then the command fails naming "acme_motion 2.1.0" and "but the index lists"
    And no lvpm.lock is written
