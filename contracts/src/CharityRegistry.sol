// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Ownable, Ownable2Step} from "@openzeppelin/contracts/access/Ownable2Step.sol";
import {MerkleProof} from "@openzeppelin/contracts/utils/cryptography/MerkleProof.sol";

/// @title CharityRegistry
/// @notice Stores one fingerprint (a Merkle root) per organisation per month, so
/// anyone can check that a transaction in an organisation's books is the same as
/// when the month was published.
///
/// The fingerprint reveals nothing about the books. No names, amounts or
/// transaction counts are stored here, and the contract never holds money.
///
/// What this proves: a record was in the published month, unchanged. What it does
/// not prove: that the record was true in the first place, or that nothing was
/// left out.
contract CharityRegistry is Ownable2Step {
    struct Anchor {
        bytes32 root;
        /// When it was published (block time, in seconds).
        uint64 anchoredAt;
    }

    /// @notice The backend wallet allowed to publish. The owner can replace it, or
    /// set it to the zero address to stop publishing.
    address public publisher;

    /// Organisation id (its UUID, as 16 bytes) => month (YYYYMM) => anchor.
    mapping(bytes16 orgId => mapping(uint32 period => Anchor)) private _anchors;

    event Anchored(bytes16 indexed orgId, uint32 indexed period, bytes32 root);
    event PublisherChanged(address indexed previousPublisher, address indexed newPublisher);

    error NotPublisher(address caller);
    error InvalidOrganisation();
    error InvalidPeriod(uint32 period);
    error EmptyRoot();
    error AlreadyAnchored(bytes16 orgId, uint32 period);
    error RenounceDisabled();

    modifier onlyPublisher() {
        if (msg.sender != publisher) revert NotPublisher(msg.sender);
        _;
    }

    /// @param initialOwner Controls who may publish. Keep this key offline.
    /// @param initialPublisher The backend's wallet.
    constructor(address initialOwner, address initialPublisher) Ownable(initialOwner) {
        _setPublisher(initialPublisher);
    }

    /// @notice Publishes an organisation's fingerprint for a month. Permanent:
    /// nobody, including the owner, can change or remove it afterwards.
    /// @param period The month as YYYYMM, e.g. 202612 for December 2026.
    function anchor(bytes16 orgId, uint32 period, bytes32 root) external onlyPublisher {
        if (orgId == bytes16(0)) revert InvalidOrganisation();
        if (!_isMonth(period)) revert InvalidPeriod(period);
        if (root == bytes32(0)) revert EmptyRoot();
        if (_anchors[orgId][period].root != bytes32(0)) revert AlreadyAnchored(orgId, period);

        // casting to 'uint64' is safe because it holds seconds for 584 billion years
        // forge-lint: disable-next-line(unsafe-typecast)
        _anchors[orgId][period] = Anchor({root: root, anchoredAt: uint64(block.timestamp)});
        emit Anchored(orgId, period, root);
    }

    /// @notice The published fingerprint, or zeros if that month isn't published.
    function getAnchor(bytes16 orgId, uint32 period) external view returns (Anchor memory) {
        return _anchors[orgId][period];
    }

    /// @notice Whether a record is in an organisation's published month.
    /// @param recordHash The salted hash of one transaction (see contracts/README.md).
    /// @param proof The sibling hashes on the path from the record to the root.
    function verify(bytes16 orgId, uint32 period, bytes32 recordHash, bytes32[] calldata proof)
        external
        view
        returns (bool)
    {
        bytes32 root = _anchors[orgId][period].root;
        if (root == bytes32(0)) return false;
        return MerkleProof.verifyCalldata(proof, root, leafOf(recordHash));
    }

    /// @notice The Merkle leaf for a record hash.
    /// @dev The 0x00 prefix makes a leaf's input 33 bytes, while an inner node's is
    /// 64, so an inner node can never be passed off as a record.
    function leafOf(bytes32 recordHash) public pure returns (bytes32) {
        return keccak256(abi.encodePacked(bytes1(0x00), recordHash));
    }

    /// @notice Replaces the publishing wallet, e.g. if its key may have leaked.
    function setPublisher(address newPublisher) external onlyOwner {
        _setPublisher(newPublisher);
    }

    /// @notice Disabled: without an owner, a leaked publisher key could never be
    /// replaced. Use `transferOwnership` to hand over instead.
    function renounceOwnership() public view override onlyOwner {
        revert RenounceDisabled();
    }

    function _setPublisher(address newPublisher) private {
        emit PublisherChanged(publisher, newPublisher);
        publisher = newPublisher;
    }

    /// 200001 to 999912, with the last two digits 01 to 12.
    function _isMonth(uint32 period) private pure returns (bool) {
        uint32 year = period / 100;
        uint32 month = period % 100;
        return year >= 2000 && year <= 9999 && month >= 1 && month <= 12;
    }
}
