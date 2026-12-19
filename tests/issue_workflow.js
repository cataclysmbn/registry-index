// Runs the github-script steps of .github/workflows/issue-manifest-pr.yml against GitHub API
// doubles. tests/issue_workflow.rs defines `workflow` (the parsed workflow) before this file and
// then awaits one entry of `tests`.

const deepEqual = (left, right) => {
  if (Object.is(left, right)) return true;
  if (
    typeof left !== "object" || typeof right !== "object" || !left || !right
  ) return false;
  if (Array.isArray(left) !== Array.isArray(right)) return false;
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length &&
    keys.every((key) =>
      Object.hasOwn(right, key) && deepEqual(left[key], right[key])
    );
};
const assertEquals = (actual, expected) => {
  if (!deepEqual(actual, expected)) {
    throw new Error(
      `expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
    );
  }
};
const assertRejects = async (run, message) => {
  try {
    await run();
  } catch (error) {
    if (message && !String(error?.message).includes(message)) throw error;
    return;
  }
  throw new Error("expected a rejection");
};

const script = (job, find) => workflow.jobs[job].steps.find(find)?.with?.script;
const guard = new Function(
  "github",
  "context",
  "core",
  `return (async () => {${
    script("prepare", (step) => step.id === "guard")
  }})()`,
);

const snapshot = {
  number: 1,
  body: "manifest",
  updated_at: "2026-10-09T00:00:00Z",
  state: "open",
  labels: [{ name: "manifest" }],
  user: { login: "submitter", id: 123 },
};
const fixture = ({
  current = snapshot,
  sha = "a".repeat(40),
  statuses = [{
    context: "Issue manifest validation",
    creator: { login: "github-actions[bot]" },
    description: "Issue #1: validated",
  }],
  refError = 0,
} = {}) => {
  const outputs = {};
  const failures = [];
  const writes = [];
  const github = {
    rest: {
      issues: { get: () => Promise.resolve({ data: current }) },
      git: {
        getRef: () =>
          refError
            ? Promise.reject(
              Object.assign(new Error("GitHub API failed"), {
                status: refError,
              }),
            )
            : Promise.resolve({ data: { object: { sha } } }),
      },
      repos: {
        // GitHub omits creator from combined statuses; only the status list carries it
        getCombinedStatusForRef: () =>
          Promise.resolve({
            data: {
              statuses: statuses.map(({ creator: _, ...status }) => status),
            },
          }),
        listCommitStatusesForRef: ({ ref, per_page = 30, page = 1 }) =>
          Promise.resolve({
            data: ref === sha
              ? statuses.slice((page - 1) * per_page, page * per_page)
              : [],
          }),
        createCommitStatus: (value) => {
          writes.push(value);
          return Promise.resolve();
        },
      },
    },
    paginate: async (method, params) => {
      const all = [];
      for (let page = 1;; page++) {
        const { data } = await method({ ...params, page });
        if (!data.length) return all;
        all.push(...data);
      }
    },
  };
  const context = {
    repo: { owner: "example", repo: "registry" },
    payload: { issue: snapshot },
  };
  const core = {
    notice: () => {},
    setFailed: (message) => failures.push(message),
    setOutput: (key, value) => outputs[key] = value,
  };
  return {
    run: () => guard(github, context, core),
    outputs,
    failures,
    writes,
    github,
    context,
    core,
  };
};

const prepareCommit = new Function(
  "github",
  "context",
  "core",
  "require",
  "process",
  `return (async () => {${
    script("publish", (step) => step.id === "commit")
  }})()`,
);
const reportComment = new Function(
  "github",
  "context",
  "core",
  "require",
  "process",
  `return (async () => {${
    script("publish", (step) =>
      step.with?.script?.includes("registry-index-issue-manifest"))
  }})()`,
);
const commitGit = {
  getCommit: () => Promise.resolve({ data: { tree: { sha: "base-tree" } } }),
  createBlob: () => Promise.resolve({ data: { sha: "new-blob" } }),
  createTree: () => Promise.resolve({ data: { sha: "new-tree" } }),
};
const commitEnv = {
  env: {
    ID: "demo",
    OUT: "/artifact",
    RUN_URL: "https://github.com/example/registry/actions/runs/1",
  },
};
const readManifest = () => ({ readFileSync: () => "id: demo\n" });

const closePr = (state, pulls) => {
  const closed = [];
  const lists = [];
  const github = {
    rest: {
      issues: { get: () => Promise.resolve({ data: { ...snapshot, state } }) },
      pulls: {
        list: (value) => {
          lists.push(value);
          return Promise.resolve({ data: pulls });
        },
        update: (value) => {
          closed.push(value);
          return Promise.resolve();
        },
      },
    },
  };
  const context = {
    repo: { owner: "example", repo: "registry" },
    payload: { issue: { ...snapshot, state: "closed" } },
  };
  const close = script("close-pr", (step) => step.id === "close");
  return {
    run: () =>
      new Function("github", "context", `return (async () => {${close}})()`)(
        github,
        context,
      ),
    closed,
    lists,
  };
};

const tests = {
  "publication guard refuses stale and closed issue snapshots": async () => {
    for (
      const current of [{ ...snapshot, body: "edited" }, {
        ...snapshot,
        state: "closed",
      }, { ...snapshot, labels: [] }]
    ) {
      const test = fixture({ current });
      await test.run();
      assertEquals(test.outputs, {});
      assertEquals(test.writes, []);
    }
  },

  "publication guard ignores updated_at bumps from comments": async () => {
    const test = fixture({
      current: { ...snapshot, updated_at: "2026-10-09T00:00:15Z" },
    });
    await test.run();
    assertEquals(test.outputs.current, "true");
    assertEquals(test.failures, []);
  },

  "publication guard refuses human or unverified branch heads": async () => {
    for (
      const statuses of [[], [{
        context: "Issue manifest validation",
        creator: { login: "human" },
        description: "Issue #1: validated",
      }], [{
        context: "Issue manifest validation",
        creator: { login: "github-actions[bot]" },
        description: "Issue #2: validated",
      }]]
    ) {
      const test = fixture({ statuses });
      await test.run();
      assertEquals(test.failures.length, 1);
      assertEquals(test.outputs, {});
      assertEquals(test.writes, []);
    }
  },

  "publication guard invalidates an owned previous head and supplies its lease":
    async () => {
      const test = fixture();
      await test.run();
      assertEquals(test.outputs, { sha: "a".repeat(40), current: "true" });
      assertEquals(test.failures, []);
      assertEquals(test.writes, [{
        owner: "example",
        repo: "registry",
        sha: "a".repeat(40),
        state: "pending",
        context: "Issue manifest validation",
        description: "Issue #1: revalidation required",
      }]);
    },

  "publication guard treats only HTTP 404 as a missing branch": async () => {
    const missing = fixture({ refError: 404 });
    await missing.run();
    assertEquals(missing.outputs, { current: "true" });
    assertEquals(missing.writes, []);
    await assertRejects(fixture({ refError: 403 }).run);
  },

  "publication guard recognizes the latest failed status as bot ownership":
    async () => {
      const test = fixture({
        statuses: [{
          context: "Issue manifest validation",
          creator: { login: "github-actions[bot]" },
          description: "Issue #1: update failed validation or publication",
        }],
      });
      await test.run();
      assertEquals(test.outputs.current, "true");
      assertEquals(test.failures, []);
    },

  "publication guard finds bot ownership beyond the first status page":
    async () => {
      const test = fixture({
        statuses: [
          ...Array.from({ length: 100 }, () => ({
            context: "Semantic PR",
            creator: { login: "semantic-prs[bot]" },
            description: "ready to be squashed",
          })),
          {
            context: "Issue manifest validation",
            creator: { login: "github-actions[bot]" },
            description: "Issue #1: validated",
          },
        ],
      });
      await test.run();
      assertEquals(test.outputs.current, "true");
      assertEquals(test.failures, []);
    },

  "failed validation still schedules terminal publication cleanup": () => {
    assertEquals(workflow.jobs.validate.needs, "prepare");
    const allowed = new Function(
      "needs",
      "always",
      `return ${workflow.jobs.publish.if}`,
    );
    assertEquals(
      allowed({
        prepare: { outputs: { current: "true", sha: "a".repeat(40) } },
        validate: { result: "failure", outputs: {} },
      }, () => true),
      true,
    );
  },

  "a refused publication guard still schedules the bot report": () => {
    const allowed = (result) =>
      new Function("needs", "always", `return ${workflow.jobs.publish.if}`)({
        prepare: { result, outputs: {} },
        validate: { result: "skipped", outputs: {} },
      }, () => true);
    assertEquals(allowed("failure"), true);
    assertEquals(Boolean(allowed("success")), false);
    assertEquals(Boolean(allowed("skipped")), false);
  },

  "a refused publication guard leaves the unowned branch head unmarked": () => {
    const step = workflow.jobs.publish.steps.find((step) =>
      step.name === "Mark failed updates on the previous PR head"
    );
    const marks = new Function("needs", "steps", "always", `return ${step.if}`);
    assertEquals(
      Boolean(marks(
        {
          prepare: { result: "failure", outputs: {} },
          validate: { result: "skipped", outputs: {} },
        },
        { commit: { outcome: "skipped" }, pr: { outcome: "skipped" } },
        () => true,
      )),
      false,
    );
  },

  "commit preparation exposes a SHA only after its ownership status succeeds":
    async () => {
      for (const failStatus of [false, true]) {
        const test = fixture();
        const operations = [];
        const github = {
          ...test.github,
          rest: {
            ...test.github.rest,
            git: {
              ...commitGit,
              createCommit: () => {
                operations.push("commit");
                return Promise.resolve({ data: { sha: "new-commit" } });
              },
            },
            repos: {
              getContent: () => Promise.resolve({ data: { sha: "old-blob" } }),
              createCommitStatus: () => {
                operations.push("status");
                return failStatus
                  ? Promise.reject(new Error("status failed"))
                  : Promise.resolve();
              },
            },
          },
        };
        const run = () =>
          prepareCommit(
            github,
            { ...test.context, sha: "base-commit" },
            test.core,
            readManifest,
            commitEnv,
          );
        if (failStatus) {
          await assertRejects(run, "status failed");
          assertEquals(test.outputs, {});
        } else {
          await run();
          assertEquals(test.outputs, {
            sha: "new-commit",
            title: "fix: update demo manifest",
          });
        }
        assertEquals(operations, ["commit", "status"]);
      }
    },

  "bot comment lookup stops at the first match or its page budget":
    async () => {
      for (const found of [true, false]) {
        const test = fixture();
        let pages = 0;
        const edits = [];
        const warnings = [];
        const github = {
          ...test.github,
          rest: {
            ...test.github.rest,
            issues: {
              ...test.github.rest.issues,
              listComments: () => {},
              updateComment: (value) => {
                edits.push(value);
                return Promise.resolve();
              },
              createComment: () => {
                throw new Error(
                  "must not duplicate an existing or unlocated comment",
                );
              },
            },
          },
          paginate: {
            iterator: () => ({
              [Symbol.asyncIterator]: () => ({
                next: () => {
                  pages++;
                  if (pages > 10) throw new Error("unbounded comment scan");
                  return Promise.resolve({
                    done: false,
                    value: {
                      data: found
                        ? [{
                          id: 1,
                          user: { login: "github-actions[bot]" },
                          body:
                            "<!-- registry-index-issue-manifest --> old report",
                        }]
                        : Array.from(
                          { length: 100 },
                          () => ({ user: { login: "human" }, body: "comment" }),
                        ),
                    },
                  });
                },
              }),
            }),
          },
        };
        await reportComment(
          github,
          { ...test.context, issue: { number: 1 } },
          { ...test.core, warning: (message) => warnings.push(message) },
          () => ({ existsSync: () => false }),
          { env: {} },
        );
        assertEquals(pages, found ? 1 : 10);
        assertEquals(edits.length, found ? 1 : 0);
        assertEquals(warnings.length, found ? 0 : 1);
      }
    },

  "commit preparation ignores updated_at bumps from comments": async () => {
    const test = fixture({
      current: { ...snapshot, updated_at: "2026-10-09T00:00:15Z" },
    });
    const github = {
      ...test.github,
      rest: {
        ...test.github.rest,
        git: {
          ...commitGit,
          createCommit: () => Promise.resolve({ data: { sha: "new-commit" } }),
        },
        repos: {
          getContent: () => Promise.resolve({ data: { sha: "old-blob" } }),
          createCommitStatus: () => Promise.resolve(),
        },
      },
    };
    await prepareCommit(
      github,
      { ...test.context, sha: "base-commit" },
      test.core,
      readManifest,
      commitEnv,
    );
    assertEquals(test.failures, []);
    assertEquals(test.outputs.sha, "new-commit");
  },

  "bot report is skipped when the issue body changed, closed or lost its label":
    async () => {
      for (
        const current of [{ ...snapshot, body: "edited" }, {
          ...snapshot,
          state: "closed",
        }, { ...snapshot, labels: [] }]
      ) {
        const test = fixture({ current });
        const github = {
          ...test.github,
          paginate: {
            iterator: () => {
              throw new Error("must not post a report");
            },
          },
        };
        await reportComment(
          github,
          {
            ...test.context,
            issue: { number: 1 },
            payload: { issue: snapshot },
          },
          test.core,
          () => ({ existsSync: () => false }),
          { env: {} },
        );
      }
    },

  "bot report replaces an earlier success when the publication guard refuses":
    async () => {
      const test = fixture();
      const edits = [];
      const github = {
        ...test.github,
        rest: {
          ...test.github.rest,
          issues: {
            ...test.github.rest.issues,
            listComments: () => {},
            updateComment: (value) => {
              edits.push(value);
              return Promise.resolve();
            },
          },
        },
        paginate: {
          iterator: () => [{
            data: [{
              id: 1,
              user: { login: "github-actions[bot]" },
              body:
                "<!-- registry-index-issue-manifest -->\nManifest validation: **success**. Pull request: https://github.com/example/registry/pull/2",
            }],
          }],
        },
      };
      await reportComment(
        github,
        { ...test.context, issue: { number: 1 } },
        test.core,
        () => ({ existsSync: () => false }),
        { env: { PREPARE: "failure" } },
      );
      assertEquals(edits.length, 1);
      assertEquals(
        edits[0].body.split("\n")[1].startsWith(
          "Manifest validation: **failure**. The bot could not process this edit",
        ),
        true,
      );
    },

  "closing the issue closes its open bot pull request": async () => {
    const bot = { login: "github-actions[bot]" };
    const run = closePr("closed", [{ number: 40, user: bot }, {
      number: 41,
      user: { login: "human" },
    }]);
    await run.run();
    assertEquals(run.lists, [{
      owner: "example",
      repo: "registry",
      head: "example:manifest/issue-1",
      state: "open",
    }]);
    assertEquals(run.closed, [{
      owner: "example",
      repo: "registry",
      pull_number: 40,
      state: "closed",
    }]);
  },

  "closing the issue keeps the pull request after a reopen": async () => {
    const run = closePr("open", [{
      number: 40,
      user: { login: "github-actions[bot]" },
    }]);
    await run.run();
    assertEquals(run.closed, []);
  },
};
