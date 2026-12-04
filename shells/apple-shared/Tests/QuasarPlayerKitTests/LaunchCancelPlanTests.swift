/// Self-test for `LaunchCancelPlan` (ACC-143 review): a fresh launch's cancel must queue the
/// server-side stop (else a launch whose call already returned leaks its reservation); a
/// reattach/takeover cancel must NOT (it would delete a game the user asked to resume, possibly
/// another client's).
@main
enum LaunchCancelPlanTests {
    static func main() {
        precondition(
            LaunchCancelPlan.plan(for: .freshLaunch) == LaunchCancelPlan(cancelToken: true, queueStop: true),
            "fresh launch cancel must trip the token and queue a stop")
        precondition(
            LaunchCancelPlan.plan(for: .reattach) == LaunchCancelPlan(cancelToken: true, queueStop: false),
            "reattach cancel must only leave: token, no stop")
        print("==> LaunchCancelPlanTests: all checks passed")
    }
}
