module RoomAccess

// One managed room, one bound profile per approved account, one publication.
// A grant represents a live session. Expiry or account key rotation kills it.
// The first registered member is the owner, even before the first epoch.
sig Member {}
one sig Owner extends Member {}
sig Approved in Member {}
var sig Registered, Live, Active, PublishedTo in Member {}

fun editors: set Member { Owner & Live }
fun participants: set Member { Live & Active }
fun readers: set Member { participants & PublishedTo }

pred login[m: Member] {
  m in Approved
  Registered' = Registered + m
  Live' = Live + m
  Active' = Active
  PublishedTo' = PublishedTo
}

pred invalidate[m: Member] {
  m in Live
  Live' = Live - m
  Registered' = Registered
  Active' = Active
  PublishedTo' = PublishedTo
}

pred rotate[actor: Member] {
  actor in editors
  Owner in Active'
  Active' in Registered
  Registered' = Registered
  Live' = Live
  PublishedTo' = PublishedTo
}

pred publish[actor: Member] {
  actor in participants
  no PublishedTo
  PublishedTo' = Active
  Registered' = Registered
  Live' = Live
  Active' = Active
}

fact Room {
  Owner in Approved
  Registered = Owner
  Live = Owner
  no Active
  no PublishedTo
  always (some m: Member | login[m] or invalidate[m] or rotate[m] or publish[m])
}

assert Approval {
  always (Registered + Live + Active + PublishedTo in Approved)
}
assert OwnerOnly {
  always (all m: Member | rotate[m] implies m = Owner and m in Live)
}
assert DataAccess {
  always (participants in Active & Live and readers in participants)
}
assert Publication {
  always (all m: Member | publish[m] implies
    (m in Live & Active and PublishedTo' = Active))
}
assert History {
  always (some PublishedTo implies PublishedTo' = PublishedTo)
  always (readers in PublishedTo)
}
assert SessionLoss {
  always (all m: Member | invalidate[m] implies
    after (m not in editors + participants + readers))
}

// Witnesses prevent an empty policy from passing every safety check.
pred Rejoin {
  some m: Member - Owner |
    eventually (m in readers and after (m in Live - Active and eventually m in readers))
}
pred LateJoin {
  some m: Member - Owner |
    eventually (some PublishedTo and m in participants - PublishedTo)
}

check Approval for exactly 3 Member, 1..7 steps expect 0
check OwnerOnly for exactly 3 Member, 1..7 steps expect 0
check DataAccess for exactly 3 Member, 1..7 steps expect 0
check Publication for exactly 3 Member, 1..7 steps expect 0
check History for exactly 3 Member, 1..7 steps expect 0
check SessionLoss for exactly 3 Member, 1..7 steps expect 0
run Rejoin for exactly 3 Member, 1..7 steps expect 1
run LateJoin for exactly 3 Member, 1..7 steps expect 1
