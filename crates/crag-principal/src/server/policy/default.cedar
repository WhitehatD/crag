// Whoever an issuer vouches for may read. The organisation's settings say
// which issuers, and which of the names they vouch for.
@id("crag-read")
permit (principal, action in Crag::Action::"read_only", resource)
when { principal has vouched };

// An enrolled device is for one core, and no other rule takes it further.
@id("crag-device-core")
forbid (principal, action, resource)
when {
  principal has vouched.device.method &&
  principal.vouched.device.method == "enrolled_key"
}
unless {
  principal.vouched.device.hasTag("core") &&
  principal.vouched.device.getTag("core") == resource.id &&
  principal has vouched.organisation &&
  principal.vouched.organisation.subject == resource.organisation
};

// They may append too, but an enrolled device only when its role says so.
// Another issuer's device has no role here, whatever its tags are.
@id("crag-append")
permit (principal, action == Crag::Action::"append", resource)
when { principal has vouched }
unless {
  principal has vouched.device.method &&
  principal.vouched.device.method == "enrolled_key" &&
  !(principal.vouched.device.hasTag("role") &&
    ["writer", "owner"].contains(principal.vouched.device.getTag("role")))
};

// A device enrolled as an owner manages the core, and what it starts does not.
@id("crag-owner")
permit (principal, action == Crag::Action::"admin", resource)
when {
  principal has vouched.device.method &&
  principal.vouched.device.method == "enrolled_key" &&
  principal.vouched.device.hasTag("role") &&
  principal.vouched.device.getTag("role") == "owner"
}
unless { principal has vouched.sub_agent };

// In a personal core the owner's agents need nobody to vouch for them.
@id("crag-personal")
permit (
  principal,
  action in [Crag::Action::"read_only", Crag::Action::"append"],
  resource
)
when { resource.personal };
