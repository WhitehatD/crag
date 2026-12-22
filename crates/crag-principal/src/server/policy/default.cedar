// Whoever an issuer vouches for may read. The organisation's settings say
// which issuers, and which of the names they vouch for.
@id("crag-read")
permit (principal, action in Crag::Action::"read_only", resource)
when { principal has vouched };

// They may append too, but an enrolled device only when its role says so.
@id("crag-append")
permit (principal, action == Crag::Action::"append", resource)
when { principal has vouched }
unless {
  principal has vouched.device &&
  !(principal.vouched.device.hasTag("role") &&
    ["writer", "admin"].contains(principal.vouched.device.getTag("role")))
};

// A device enrolled as an administrator is one, and what it starts is not.
@id("crag-admin")
permit (principal, action == Crag::Action::"admin", resource)
when {
  principal has vouched.device &&
  principal.vouched.device.hasTag("role") &&
  principal.vouched.device.getTag("role") == "admin"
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
