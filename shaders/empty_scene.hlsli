// Native AA experiment for a renderer that builds no acceleration structures.
// Model an empty scene at the query boundary. The original entry point still
// runs its miss handling, counter updates, wave operations and UAV writes.
// There are no candidates. Hit-only fields get deterministic placeholders
// because some generated shaders fetch them before testing CommittedStatus.
struct EmptySceneQuery
{
    float limit;
    void TraceRayInline(uint scene, uint flags, uint mask, RayDesc ray) { limit = ray.TMax; }
    bool Proceed() { return false; }
    void Abort() {}
    void CommitNonOpaqueTriangleHit() {}
    uint CommittedStatus() { return COMMITTED_NOTHING; }
    float CommittedRayT() { return limit; }
    bool CommittedTriangleFrontFace() { return false; }
    float2 CommittedTriangleBarycentrics() { return float2(0, 0); }
    uint CommittedGeometryIndex() { return 0; }
    uint CommittedInstanceContributionToHitGroupIndex() { return 0; }
    uint CommittedInstanceID() { return 0; }
    uint CommittedInstanceIndex() { return 0; }
    uint CommittedPrimitiveIndex() { return 0; }
    float3x4 CommittedObjectToWorld3x4() { return (float3x4)0; }
    uint CandidateType() { return 0; }
    uint CandidateGeometryIndex() { return 0; }
    uint CandidateInstanceContributionToHitGroupIndex() { return 0; }
    uint CandidateInstanceID() { return 0; }
    uint CandidatePrimitiveIndex() { return 0; }
    float CandidateTriangleRayT() { return limit; }
    bool CandidateTriangleFrontFace() { return false; }
    float2 CandidateTriangleBarycentrics() { return float2(0, 0); }
};
