import Foundation
import UserNotifications

/// Delivers native macOS banners for incoming Homestead proposals with inline
/// Approve, Reject, and Review in Console actions.
///
/// Safely degrades to a no-op when running outside an `.app` bundle (for example
/// under `swift run` or `swift test`) where `UNUserNotificationCenter.current()`
/// cannot initialize.
public final class UserNotificationProposalNotifier: NSObject, ProposalNotifying, UNUserNotificationCenterDelegate, @unchecked Sendable {
    public static let categoryIdentifier = "HOMESTEAD_PROPOSAL_REVIEW"
    public static let approveActionIdentifier = "HOMESTEAD_APPROVE_PROPOSAL"
    public static let rejectActionIdentifier = "HOMESTEAD_REJECT_PROPOSAL"
    public static let reviewActionIdentifier = "HOMESTEAD_REVIEW_PROPOSAL"

    private let lock = NSLock()
    private var onApprove: (@Sendable (String) async -> Void)?
    private var onReject: (@Sendable (String) async -> Void)?
    private var onOpenInbox: (@Sendable () async -> Void)?
    private var authorizationRequested = false

    private var isBundledApp: Bool {
        Bundle.main.bundleURL.pathExtension == "app" && Bundle.main.bundleIdentifier != nil
    }

    public override init() {
        super.init()
    }

    public func configure(
        onApprove: @escaping @Sendable (String) async -> Void,
        onReject: @escaping @Sendable (String) async -> Void,
        onOpenInbox: @escaping @Sendable () async -> Void
    ) async {
        lock.lock()
        self.onApprove = onApprove
        self.onReject = onReject
        self.onOpenInbox = onOpenInbox
        lock.unlock()

        guard isBundledApp else { return }
        let center = UNUserNotificationCenter.current()
        center.delegate = self

        let approve = UNNotificationAction(
            identifier: Self.approveActionIdentifier,
            title: "Approve",
            options: []
        )
        let reject = UNNotificationAction(
            identifier: Self.rejectActionIdentifier,
            title: "Reject",
            options: [.destructive]
        )
        let review = UNNotificationAction(
            identifier: Self.reviewActionIdentifier,
            title: "Review in Console",
            options: [.foreground]
        )
        let category = UNNotificationCategory(
            identifier: Self.categoryIdentifier,
            actions: [approve, reject, review],
            intentIdentifiers: [],
            options: [.customDismissAction]
        )
        center.setNotificationCategories([category])
    }

    public func requestAuthorizationIfNeeded() async {
        guard isBundledApp else { return }
        let shouldRequest: Bool = {
            lock.lock()
            defer { lock.unlock() }
            if authorizationRequested { return false }
            authorizationRequested = true
            return true
        }()
        guard shouldRequest else { return }
        let center = UNUserNotificationCenter.current()
        _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
    }

    public func notifyNewProposal(_ proposal: ProposalSummary) async {
        guard isBundledApp else { return }
        await requestAuthorizationIfNeeded()

        let content = UNMutableNotificationContent()
        content.title = proposal.title.isEmpty ? "New Homestead Proposal" : proposal.title
        content.subtitle = proposal.notificationSubtitle
        content.body = proposal.notificationBody
        content.sound = .default
        content.categoryIdentifier = Self.categoryIdentifier
        content.userInfo = [
            "proposal_id": proposal.id,
            "proposal_path": proposal.path,
        ]

        let request = UNNotificationRequest(
            identifier: Self.notificationIdentifier(for: proposal.id),
            content: content,
            trigger: nil
        )
        try? await UNUserNotificationCenter.current().add(request)
    }

    public func removeNotification(forProposalID id: String) async {
        guard isBundledApp else { return }
        let identifier = Self.notificationIdentifier(for: id)
        let center = UNUserNotificationCenter.current()
        center.removeDeliveredNotifications(withIdentifiers: [identifier])
        center.removePendingNotificationRequests(withIdentifiers: [identifier])
    }

    public static func notificationIdentifier(for proposalID: String) -> String {
        "homestead-proposal-\(proposalID)"
    }

    // MARK: - UNUserNotificationCenterDelegate

    public func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .sound, .list])
    }

    public func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let proposalID = response.notification.request.content.userInfo["proposal_id"] as? String
        let actionID = response.actionIdentifier

        lock.lock()
        let approveHandler = onApprove
        let rejectHandler = onReject
        let openInboxHandler = onOpenInbox
        lock.unlock()

        Task {
            switch actionID {
            case Self.approveActionIdentifier:
                if let proposalID {
                    await approveHandler?(proposalID)
                }
            case Self.rejectActionIdentifier:
                if let proposalID {
                    await rejectHandler?(proposalID)
                }
            case Self.reviewActionIdentifier, UNNotificationDefaultActionIdentifier:
                await openInboxHandler?()
            default:
                break
            }
            await MainActor.run {
                completionHandler()
            }
        }
    }
}
