import Init

/-!
Schnorr invite-possession algebra: room = xG, commitment = rG, response =
r + c*x, verifier checks zG = R + cX. The scalar and point operations and
laws are explicit parameters; this is not a model of the Rust API.

For fixed c we construct an accepting transcript from just X and a chosen
response, and prove the real/simulated transcripts correspond under a
bijection on the nonce/response. We do not prove a probability distribution,
that the implementation samples uniformly, or zero knowledge after replacing
c with a Fiat–Shamir hash of the transcript. Extraction proves algebraic
special soundness for distinct challenges with invertible difference; it does
not prove knowledge soundness of the noninteractive Rust protocol.

No correspondence to Ristretto decoding, checks of nonzero values, Ed25519,
the SHA-512 transcript (domain, room, account fingerprint, label, commitment),
encoding, replay, anonymity, AEAD, side channels,
or production cryptographic safety is claimed.
-/
set_option autoImplicit false

namespace Antikythera.Schnorr

structure Algebra (Scalar Point : Type) where
  addS : Scalar → Scalar → Scalar
  subS : Scalar → Scalar → Scalar
  mulS : Scalar → Scalar → Scalar
  oneS : Scalar
  addP : Point → Point → Point
  subP : Point → Point → Point
  scale : Scalar → Point → Point
  addSubS : ∀ a b, subS (addS a b) b = a
  subAddS : ∀ a b, addS (subS a b) b = a
  addSubP : ∀ a b, subP (addP a b) b = a
  subAddP : ∀ a b, addP (subP a b) b = a
  subCommonLeftP : ∀ r a b, subP (addP r a) (addP r b) = subP a b
  scaleAdd : ∀ a b p, scale (addS a b) p = addP (scale a p) (scale b p)
  scaleSub : ∀ a b p, scale (subS a b) p = subP (scale a p) (scale b p)
  scaleMul : ∀ a b p, scale (mulS a b) p = scale a (scale b p)
  scaleOne : ∀ p, scale oneS p = p

structure Transcript (Scalar Point : Type) where
  commitment : Point
  challenge : Scalar
  response : Scalar

variable {Scalar Point : Type}

def room (a : Algebra Scalar Point) (generator : Point) (witness : Scalar) : Point :=
  a.scale witness generator

def respond (a : Algebra Scalar Point) (witness nonce challenge : Scalar) : Scalar :=
  a.addS nonce (a.mulS challenge witness)

def honest (a : Algebra Scalar Point) (generator : Point)
    (witness nonce challenge : Scalar) : Transcript Scalar Point :=
  ⟨a.scale nonce generator, challenge, respond a witness nonce challenge⟩

def accepts (a : Algebra Scalar Point) (generator publicRoom : Point)
    (t : Transcript Scalar Point) : Prop :=
  a.scale t.response generator = a.addP t.commitment (a.scale t.challenge publicRoom)

-- No witness parameter. The verifier challenge must be chosen independently
-- and held fixed in this statement.
def simulate (a : Algebra Scalar Point) (generator publicRoom : Point)
    (challenge response : Scalar) : Transcript Scalar Point :=
  ⟨a.subP (a.scale response generator) (a.scale challenge publicRoom), challenge, response⟩

theorem honest_proof_accepts
    (a : Algebra Scalar Point) (generator : Point) (witness nonce challenge : Scalar) :
    accepts a generator (room a generator witness) (honest a generator witness nonce challenge) := by
  simp only [accepts, honest, respond, room, a.scaleAdd, a.scaleMul]

theorem simulator_accepts_without_witness
    (a : Algebra Scalar Point) (generator publicRoom : Point) (challenge response : Scalar) :
    accepts a generator publicRoom (simulate a generator publicRoom challenge response) := by
  simp only [accepts, simulate, a.subAddP]

theorem every_accepting_transcript_equals_its_simulation
    (a : Algebra Scalar Point) (generator publicRoom : Point) (t : Transcript Scalar Point)
    (checked : accepts a generator publicRoom t) :
    t = simulate a generator publicRoom t.challenge t.response := by
  cases t with
  | mk commitment challenge response =>
    change a.scale response generator = a.addP commitment (a.scale challenge publicRoom) at checked
    change Transcript.mk commitment challenge response =
      Transcript.mk
        (a.subP (a.scale response generator) (a.scale challenge publicRoom)) challenge response
    rw [checked, a.addSubP]

theorem honest_eq_simulated_for_same_response
    (a : Algebra Scalar Point) (generator : Point) (witness nonce challenge : Scalar) :
    honest a generator witness nonce challenge =
      simulate a generator (room a generator witness) challenge (respond a witness nonce challenge) :=
  every_accepting_transcript_equals_its_simulation a generator (room a generator witness)
    (honest a generator witness nonce challenge) (honest_proof_accepts a generator witness nonce challenge)

-- A response corresponds to exactly one nonce at fixed witness/challenge.
-- Uniformity on a finite scalar space would therefore transfer under this
-- map, but the model does not formalize distributions or sampling.
theorem response_has_unique_nonce
    (a : Algebra Scalar Point) (witness challenge response : Scalar) :
    ∃ nonce, respond a witness nonce challenge = response ∧
      ∀ other, respond a witness other challenge = response → other = nonce := by
  refine ⟨a.subS response (a.mulS challenge witness), a.subAddS _ _, ?_⟩
  intro other equality
  unfold respond at equality
  rw [← equality, a.addSubS]

theorem fixed_challenge_simulation_matches_an_honest_transcript
    (a : Algebra Scalar Point) (generator : Point) (witness challenge response : Scalar) :
    ∃ nonce, honest a generator witness nonce challenge =
      simulate a generator (room a generator witness) challenge response := by
  obtain ⟨nonce, matching, _⟩ := response_has_unique_nonce a witness challenge response
  exact ⟨nonce, matching ▸ honest_eq_simulated_for_same_response a generator witness nonce challenge⟩

def extract (a : Algebra Scalar Point) (inverse : Scalar)
    (first second : Transcript Scalar Point) : Scalar :=
  a.mulS inverse (a.subS first.response second.response)

theorem extract_witness_from_two_accepting_transcripts
    (a : Algebra Scalar Point) (generator publicRoom : Point)
    (first second : Transcript Scalar Point) (inverse : Scalar)
    (firstOK : accepts a generator publicRoom first)
    (secondOK : accepts a generator publicRoom second)
    (sameCommitment : first.commitment = second.commitment)
    (leftInverse : a.mulS inverse (a.subS first.challenge second.challenge) = a.oneS) :
    room a generator (extract a inverse first second) = publicRoom := by
  unfold accepts at firstOK secondOK
  unfold room extract
  calc
    a.scale (a.mulS inverse (a.subS first.response second.response)) generator =
      a.scale inverse (a.scale (a.subS first.response second.response) generator) :=
        a.scaleMul _ _ _
    _ = a.scale inverse (a.subP (a.scale first.response generator) (a.scale second.response generator)) := by
      rw [a.scaleSub]
    _ = a.scale inverse (a.subP (a.scale first.challenge publicRoom) (a.scale second.challenge publicRoom)) := by
      rw [firstOK, secondOK, sameCommitment, a.subCommonLeftP]
    _ = a.scale (a.mulS inverse (a.subS first.challenge second.challenge)) publicRoom := by
      rw [a.scaleMul, a.scaleSub]
    _ = publicRoom := by rw [leftInverse, a.scaleOne]

theorem distinct_challenges_extract_an_invite_witness
    (a : Algebra Scalar Point) (generator publicRoom : Point)
    (first second : Transcript Scalar Point)
    (invertsDifference : ∀ c₁ c₂, c₁ ≠ c₂ → ∃ inv, a.mulS inv (a.subS c₁ c₂) = a.oneS)
    (firstOK : accepts a generator publicRoom first)
    (secondOK : accepts a generator publicRoom second)
    (sameCommitment : first.commitment = second.commitment)
    (distinctChallenge : first.challenge ≠ second.challenge) :
    ∃ witness, room a generator witness = publicRoom := by
  obtain ⟨inverse, leftInverse⟩ := invertsDifference _ _ distinctChallenge
  exact ⟨extract a inverse first second,
    extract_witness_from_two_accepting_transcripts a generator publicRoom first second inverse
      firstOK secondOK sameCommitment leftInverse⟩

-- A toy order-two instance checks that the algebraic assumptions are
-- satisfiable and exercises both the simulator and extractor, not Ristretto.
private def toy : Algebra Bool Bool where
  addS := Bool.xor
  subS := Bool.xor
  mulS := Bool.and
  oneS := true
  addP := Bool.xor
  subP := Bool.xor
  scale := Bool.and
  addSubS := by intro a b; cases a <;> cases b <;> rfl
  subAddS := by intro a b; cases a <;> cases b <;> rfl
  addSubP := by intro a b; cases a <;> cases b <;> rfl
  subAddP := by intro a b; cases a <;> cases b <;> rfl
  subCommonLeftP := by intro r a b; cases r <;> cases a <;> cases b <;> rfl
  scaleAdd := by intro a b p; cases a <;> cases b <;> cases p <;> rfl
  scaleSub := by intro a b p; cases a <;> cases b <;> cases p <;> rfl
  scaleMul := by intro a b p; cases a <;> cases b <;> cases p <;> rfl
  scaleOne := by intro p; cases p <;> rfl

example : accepts toy true true (simulate toy true true true false) :=
  simulator_accepts_without_witness toy true true true false

example : extract toy true (honest toy true true false false) (honest toy true true false true) = true :=
  rfl

#print axioms honest_proof_accepts
#print axioms simulator_accepts_without_witness
#print axioms every_accepting_transcript_equals_its_simulation
#print axioms fixed_challenge_simulation_matches_an_honest_transcript
#print axioms distinct_challenges_extract_an_invite_witness

end Antikythera.Schnorr
